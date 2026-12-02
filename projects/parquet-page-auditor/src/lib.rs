use serde::Serialize;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

const MAGIC: &[u8; 4] = b"PAR1";

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_metadata_bytes: usize,
    pub max_nesting_depth: u8,
    pub max_collection_items: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: 1 << 40,
            max_metadata_bytes: 16 * 1024 * 1024,
            max_nesting_depth: 64,
            max_collection_items: 1_000_000,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: String,
    pub message: String,
    pub start: u64,
    pub end: u64,
}
#[derive(Debug, Clone, Serialize)]
pub struct ColumnChunk {
    pub row_group: usize,
    pub column: usize,
    pub file_offset: u64,
    pub data_page_offset: u64,
    pub dictionary_page_offset: Option<u64>,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub encodings: Vec<String>,
    pub compression: String,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub file: String,
    pub file_size: u64,
    pub footer_start: Option<u64>,
    pub row_groups: usize,
    pub columns: usize,
    pub chunks: Vec<ColumnChunk>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug)]
pub enum AuditError {
    Io(io::Error),
    Invalid(String),
}
impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Invalid(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for AuditError {}
impl From<io::Error> for AuditError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
fn diag(code: &str, msg: impl Into<String>, start: u64, end: u64) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity: "error".into(),
        message: msg.into(),
        start,
        end,
    }
}

pub fn audit_path(path: impl AsRef<Path>) -> Result<Report, AuditError> {
    audit_path_with_limits(path, Limits::default())
}
pub fn audit_path_with_limits(
    path: impl AsRef<Path>,
    limits: Limits,
) -> Result<Report, AuditError> {
    let path = path.as_ref();
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    audit_reader_with_limits(path.display().to_string(), &mut f, size, limits)
}
pub fn audit_reader<R: Read + Seek>(
    name: String,
    r: &mut R,
    size: u64,
) -> Result<Report, AuditError> {
    audit_reader_with_limits(name, r, size, Limits::default())
}
pub fn audit_reader_with_limits<R: Read + Seek>(
    name: String,
    r: &mut R,
    size: u64,
    limits: Limits,
) -> Result<Report, AuditError> {
    let mut out = Report {
        schema_version: 1,
        file: name,
        file_size: size,
        footer_start: None,
        row_groups: 0,
        columns: 0,
        chunks: vec![],
        diagnostics: vec![],
    };
    if size > limits.max_file_bytes {
        out.diagnostics.push(diag(
            "PARQUET_FILE_TOO_LARGE",
            format!("file size {size} exceeds limit {}", limits.max_file_bytes),
            0,
            size,
        ));
        return Ok(out);
    }
    if size < 12 {
        out.diagnostics.push(diag(
            "PARQUET_TRUNCATED",
            "file is too short for Parquet header and footer",
            0,
            size,
        ));
        return Ok(out);
    }
    r.seek(SeekFrom::Start(0))?;
    let mut magic = [0; 4];
    r.read_exact(&mut magic)?;
    if &magic != MAGIC {
        out.diagnostics.push(diag(
            "PARQUET_BAD_HEADER_MAGIC",
            "missing PAR1 header",
            0,
            4,
        ));
        return Ok(out);
    }
    r.seek(SeekFrom::End(-8))?;
    let mut tail = [0; 8];
    r.read_exact(&mut tail)?;
    if &tail[4..] != MAGIC {
        out.diagnostics.push(diag(
            "PARQUET_BAD_FOOTER_MAGIC",
            "missing PAR1 footer magic",
            size - 4,
            size,
        ));
        return Ok(out);
    }
    let len = u32::from_le_bytes(tail[..4].try_into().unwrap()) as usize;
    if len > limits.max_metadata_bytes {
        out.diagnostics.push(diag(
            "PARQUET_METADATA_TOO_LARGE",
            format!(
                "metadata length {len} exceeds limit {}",
                limits.max_metadata_bytes
            ),
            size - 8,
            size - 4,
        ));
        return Ok(out);
    }
    let start = match size.checked_sub(8).and_then(|v| v.checked_sub(len as u64)) {
        Some(v) => v,
        None => {
            out.diagnostics.push(diag(
                "PARQUET_FOOTER_OUT_OF_BOUNDS",
                "footer length exceeds file bounds",
                size - 8,
                size - 4,
            ));
            return Ok(out);
        }
    };
    if start < 4 {
        out.diagnostics.push(diag(
            "PARQUET_FOOTER_OUT_OF_BOUNDS",
            "footer overlaps file header",
            start,
            size - 8,
        ));
        return Ok(out);
    }
    out.footer_start = Some(start);
    let mut bytes = vec![0; len];
    r.seek(SeekFrom::Start(start))?;
    r.read_exact(&mut bytes)?;
    if let Err(e) = parse_metadata(&bytes, start, size, &limits, &mut out) {
        out.diagnostics
            .push(diag("PARQUET_MALFORMED_METADATA", e, start, size - 8));
    }
    inspect_pages(r, &mut out, start)?;
    Ok(out)
}

fn inspect_pages<R: Read + Seek>(
    r: &mut R,
    out: &mut Report,
    footer: u64,
) -> Result<(), AuditError> {
    for chunk in &out.chunks {
        if chunk.compressed_size == 0 || chunk.file_offset < 4 {
            continue;
        }
        let mut at = chunk.file_offset;
        let end = at.saturating_add(chunk.compressed_size).min(footer);
        let mut pages = 0usize;
        while at < end && pages < 100_000 {
            pages += 1;
            r.seek(SeekFrom::Start(at))?;
            let mut header = Vec::with_capacity(16);
            let mut decoded = None;
            for _ in 0..64 {
                let mut b = [0u8; 1];
                if r.read(&mut b)? == 0 {
                    break;
                }
                header.push(b[0]);
                if let Ok((n, payload)) = page_header_len(&header) {
                    decoded = Some((n, payload));
                    break;
                }
            }
            let Some((header_len, payload_len)) = decoded else {
                out.diagnostics.push(diag(
                    "PARQUET_PAGE_HEADER_MALFORMED",
                    "page header is malformed or exceeds the 64-byte framing limit",
                    at,
                    (at + header.len() as u64).min(end),
                ));
                break;
            };
            let next = at
                .saturating_add(header_len as u64)
                .saturating_add(payload_len);
            if next > end {
                out.diagnostics.push(diag(
                    "PARQUET_PAGE_TRUNCATED",
                    "page header declares payload beyond its column chunk",
                    at,
                    end,
                ));
                break;
            }
            at = next;
        }
        if pages == 100_000 {
            out.diagnostics.push(diag(
                "PARQUET_PAGE_LIMIT",
                "page count exceeds inspection limit",
                at,
                end,
            ));
        }
    }
    Ok(())
}

// Compact Protocol page headers are thrift structs. The first field is page_type
// (i32), followed by uncompressed_page_size and compressed_page_size (i32).
fn page_header_len(bytes: &[u8]) -> Result<(usize, u64), ()> {
    let mut p = 0usize;
    let mut last = 0i16;
    let mut compressed = None;
    let mut required = 0;
    loop {
        let h = *bytes.get(p).ok_or(())?;
        p += 1;
        if h == 0 {
            break;
        }
        let id = if h >> 4 == 0 {
            let (v, n) = compact_zig(bytes, p)?;
            p = n;
            last.checked_add(i16::try_from(v).map_err(|_| ())?)
                .ok_or(())?
        } else {
            last.checked_add((h >> 4) as i16).ok_or(())?
        };
        last = id;
        match h & 15 {
            5 => {
                let (v, n) = compact_zig(bytes, p)?;
                p = n;
                if id == 1 || id == 2 {
                    if v < 0 {
                        return Err(());
                    }
                    required += 1;
                    if id == 2 {
                        compressed = Some(v as u64)
                    }
                }
            }
            12 => {
                let mut depth = 0;
                p = skip_compact_struct(bytes, p, &mut depth)?;
            }
            _ => return Err(()),
        }
    }
    if required < 2 {
        return Err(());
    }
    Ok((p, compressed.ok_or(())?))
}
fn compact_zig(b: &[u8], mut p: usize) -> Result<(i64, usize), ()> {
    let mut x = 0u64;
    for i in 0..10 {
        let v = *b.get(p).ok_or(())?;
        p += 1;
        if i == 9 && v > 1 {
            return Err(());
        }
        x |= ((v & 127) as u64) << (7 * i);
        if v & 128 == 0 {
            return Ok((((x >> 1) as i64) ^ (-((x & 1) as i64)), p));
        }
    }
    Err(())
}
fn skip_compact_struct(b: &[u8], mut p: usize, depth: &mut usize) -> Result<usize, ()> {
    *depth += 1;
    if *depth > 32 {
        return Err(());
    }
    let mut last = 0i16;
    loop {
        let h = *b.get(p).ok_or(())?;
        p += 1;
        if h == 0 {
            break;
        }
        let id = if h >> 4 == 0 {
            let (v, n) = compact_zig(b, p)?;
            p = n;
            last.checked_add(i16::try_from(v).map_err(|_| ())?)
                .ok_or(())?
        } else {
            last.checked_add((h >> 4) as i16).ok_or(())?
        };
        last = id;
        let ty = h & 15;
        p = skip_compact_value(b, p, ty, depth)?;
    }
    *depth -= 1;
    Ok(p)
}
fn skip_compact_value(b: &[u8], mut p: usize, ty: u8, d: &mut usize) -> Result<usize, ()> {
    match ty {
        1..=3 => p += 1,
        4..=6 => p = compact_zig(b, p)?.1,
        7 => p += 8,
        8 => {
            let (n, e) = compact_zig(b, p)?;
            if n < 0 {
                return Err(());
            }
            p = e.checked_add(n as usize).ok_or(())?
        }
        12 => return skip_compact_struct(b, p, d),
        9 | 10 => {
            let h = *b.get(p).ok_or(())?;
            p += 1;
            let mut n = (h >> 4) as usize;
            if n == 15 {
                let (v, e) = compact_zig(b, p)?;
                if v < 0 {
                    return Err(());
                }
                n = v as usize;
                p = e
            }
            if n > 1_000_000 {
                return Err(());
            }
            for _ in 0..n {
                p = skip_compact_value(b, p, h & 15, d)?
            }
        }
        _ => return Err(()),
    }
    if p > b.len() {
        return Err(());
    }
    Ok(p)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ty {
    Stop,
    Bool,
    I8,
    I16,
    I32,
    I64,
    Double,
    Binary,
    List,
    Set,
    Map,
    Struct,
}
struct Compact<'a> {
    b: &'a [u8],
    p: usize,
    limits: Limits,
}
impl<'a> Compact<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let v = *self
            .b
            .get(self.p)
            .ok_or("unexpected end of compact protocol")?;
        self.p += 1;
        Ok(v)
    }
    fn var(&mut self) -> Result<u64, String> {
        let mut x = 0u64;
        for i in 0..10 {
            let b = self.byte()?;
            if i == 9 && b > 1 {
                return Err("varint overflow".into());
            }
            x |= ((b & 127) as u64) << (i * 7);
            if b & 128 == 0 {
                return Ok(x);
            }
        }
        Err("unterminated varint".into())
    }
    fn zig(&mut self) -> Result<i64, String> {
        let n = self.var()?;
        Ok(((n >> 1) as i64) ^ (-((n & 1) as i64)))
    }
    fn ty(n: u8) -> Result<Ty, String> {
        match n {
            0 => Ok(Ty::Stop),
            1 | 2 => Ok(Ty::Bool),
            3 => Ok(Ty::I8),
            4 => Ok(Ty::I16),
            5 => Ok(Ty::I32),
            6 => Ok(Ty::I64),
            7 => Ok(Ty::Double),
            8 => Ok(Ty::Binary),
            9 => Ok(Ty::List),
            10 => Ok(Ty::Set),
            11 => Ok(Ty::Map),
            12 => Ok(Ty::Struct),
            _ => Err("invalid compact type".into()),
        }
    }
    fn field(&mut self, last: &mut i16) -> Result<Option<(i16, Ty)>, String> {
        let h = self.byte()?;
        if h == 0 {
            return Ok(None);
        }
        let id = if h >> 4 == 0 {
            i16::try_from(*last as i64 + self.zig()?).map_err(|_| "field id overflow")?
        } else {
            last.checked_add((h >> 4) as i16)
                .ok_or("field id overflow")?
        };
        *last = id;
        Ok(Some((id, Self::ty(h & 15)?)))
    }
    fn count(&mut self, small: usize) -> Result<usize, String> {
        let n = if small == 15 {
            usize::try_from(self.var()?).map_err(|_| "collection length overflow")?
        } else {
            small
        };
        if n > self.limits.max_collection_items {
            return Err("collection item limit exceeded".into());
        }
        Ok(n)
    }
    fn skip(&mut self, t: Ty, depth: u8) -> Result<(), String> {
        if depth > self.limits.max_nesting_depth {
            return Err("nested metadata depth limit exceeded".into());
        }
        match t {
            Ty::Bool | Ty::I8 => {
                self.byte()?;
            }
            Ty::I16 | Ty::I32 | Ty::I64 => {
                self.var()?;
            }
            Ty::Double => {
                self.take(8)?;
            }
            Ty::Binary => {
                let n = usize::try_from(self.var()?).map_err(|_| "binary length overflow")?;
                self.take(n)?;
            }
            Ty::Struct => {
                let mut l = 0;
                while let Some((_, x)) = self.field(&mut l)? {
                    self.skip(x, depth + 1)?
                }
            }
            Ty::List | Ty::Set => {
                let h = self.byte()?;
                let n = self.count((h >> 4) as usize)?;
                let x = Self::ty(h & 15)?;
                for _ in 0..n {
                    self.skip(x, depth + 1)?
                }
            }
            Ty::Map => {
                let n = usize::try_from(self.var()?).map_err(|_| "map length overflow")?;
                if n > self.limits.max_collection_items {
                    return Err("collection item limit exceeded".into());
                }
                if n > 0 {
                    let h = self.byte()?;
                    let k = Self::ty(h >> 4)?;
                    let v = Self::ty(h & 15)?;
                    for _ in 0..n {
                        self.skip(k, depth + 1)?;
                        self.skip(v, depth + 1)?
                    }
                }
            }
            Ty::Stop => return Err("unexpected stop type".into()),
        }
        Ok(())
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let e = self.p.checked_add(n).ok_or("length overflow")?;
        let s = self.b.get(self.p..e).ok_or("truncated value")?;
        self.p = e;
        Ok(s)
    }
    fn i64(&mut self) -> Result<i64, String> {
        self.zig()
    }
    fn list(&mut self) -> Result<(Ty, usize), String> {
        let h = self.byte()?;
        Ok((Self::ty(h & 15)?, self.count((h >> 4) as usize)?))
    }
}
fn parse_metadata(
    b: &[u8],
    base: u64,
    size: u64,
    limits: &Limits,
    out: &mut Report,
) -> Result<(), String> {
    let mut c = Compact {
        b,
        p: 0,
        limits: *limits,
    };
    let mut last = 0;
    while let Some((id, t)) = c.field(&mut last)? {
        match id {
            4 => {
                if t != Ty::List {
                    return Err("row_groups has wrong type".into());
                }
                let (et, n) = c.list()?;
                if et != Ty::Struct {
                    return Err("row group list has wrong element type".into());
                }
                out.row_groups = n;
                for rg in 0..n {
                    parse_row_group(&mut c, base, size, rg, out)?
                }
            }
            _ => c.skip(t, 0)?,
        }
    }
    if c.p != b.len() {
        return Err("trailing bytes in file metadata".into());
    }
    Ok(())
}
fn parse_row_group(
    c: &mut Compact<'_>,
    base: u64,
    size: u64,
    rg: usize,
    out: &mut Report,
) -> Result<(), String> {
    let mut last = 0;
    let mut ranges = Vec::new();
    let mut declared_total = None;
    while let Some((id, t)) = c.field(&mut last)? {
        match id {
            1 => {
                let (et, n) = c.list()?;
                if t != Ty::List || et != Ty::Struct {
                    return Err("columns has wrong type".into());
                }
                out.columns = out.columns.checked_add(n).ok_or("column count overflow")?;
                for col in 0..n {
                    let (chunk, range) = parse_column(c, base, size, rg, col, out)?;
                    ranges.push(range);
                    out.chunks.push(chunk)
                }
            }
            2 => {
                if t != Ty::I64 {
                    return Err("row group total_byte_size has wrong type".into());
                }
                let v = c.i64()?;
                if v < 0 {
                    return Err("negative row group total size".into());
                }
                declared_total = Some(v as u64)
            }
            _ => c.skip(t, 0)?,
        }
    }
    ranges.sort_unstable();
    for w in ranges.windows(2) {
        if w[1].0 < w[0].1 {
            out.diagnostics.push(diag(
                "PARQUET_OVERLAPPING_CHUNKS",
                "column chunk byte ranges overlap",
                w[1].0,
                w[0].1.min(w[1].1),
            ))
        }
    }
    if let Some(total) = declared_total {
        let observed = out
            .chunks
            .iter()
            .filter(|x| x.row_group == rg)
            .try_fold(0u64, |a, x| a.checked_add(x.uncompressed_size))
            .unwrap_or(u64::MAX);
        if total != observed {
            out.diagnostics.push(diag(
                "PARQUET_ROW_GROUP_SIZE_MISMATCH",
                format!("declared total_byte_size {total} differs from column total {observed}"),
                0,
                0,
            ))
        }
    }
    Ok(())
}
fn parse_column(
    c: &mut Compact<'_>,
    base: u64,
    size: u64,
    rg: usize,
    col: usize,
    out: &mut Report,
) -> Result<(ColumnChunk, (u64, u64)), String> {
    let mut last = 0;
    let (mut offset, mut clen, mut ulen) = (None, None, None);
    let (mut enc, mut codec, mut data_page, mut dict_page) = (Vec::new(), None, None, None);
    let mut indexes = Vec::new();
    while let Some((id, t)) = c.field(&mut last)? {
        match id {
            2 => {
                let v = c.i64()?;
                if v < 0 {
                    return Err("negative file_offset".into());
                }
                offset = Some(v as u64)
            }
            3 => {
                if t != Ty::Struct {
                    return Err("meta_data has wrong type".into());
                }
                let x = parse_column_meta(c)?;
                clen = Some(x.compressed);
                ulen = Some(x.uncompressed);
                enc = x.encodings;
                codec = Some(x.compression);
                data_page = Some(x.data_page);
                dict_page = x.dictionary_page
            }
            4..=7 => {
                if t != Ty::I64 {
                    return Err("page index reference has wrong type".into());
                }
                let v = c.i64()?;
                if v < 0 {
                    return Err("negative page index reference".into());
                }
                indexes.push((id, v as u64))
            }
            _ => c.skip(t, 0)?,
        }
    }
    let start = offset.or(data_page).unwrap_or(0);
    let len = clen.unwrap_or(0);
    let end = start.checked_add(len);
    if (len > 0 && start < 4)
        || end.is_none()
        || end.is_some_and(|e| e > size || (base > 4 && len > 0 && e > base))
    {
        out.diagnostics.push(diag(
            "PARQUET_CHUNK_OUT_OF_BOUNDS",
            "column chunk range overflows, precedes data, or overlaps footer",
            start,
            end.unwrap_or(u64::MAX),
        ))
    }
    if let (Some(a), Some(b)) = (ulen, clen) {
        if a == 0 && b != 0 {
            out.diagnostics.push(diag(
                "PARQUET_INVALID_COLUMN_SIZE",
                "compressed data exists with zero uncompressed size",
                start,
                end.unwrap_or(u64::MAX),
            ))
        }
    }
    let mut io = std::collections::HashMap::new();
    let mut il = std::collections::HashMap::new();
    for (id, v) in indexes {
        if id == 4 || id == 6 {
            io.insert(id, v);
        } else {
            il.insert(id, v);
        }
    }
    for (oi, li) in [(4, 5), (6, 7)] {
        if let Some(&at) = io.get(&oi) {
            let n = il.get(&li).copied().unwrap_or(1);
            match at.checked_add(n) {
                Some(e) if at >= base && e <= size => {}
                Some(e) => out.diagnostics.push(diag(
                    "PARQUET_PAGE_INDEX_OUT_OF_BOUNDS",
                    "page index range overlaps footer or exceeds file size",
                    at,
                    e,
                )),
                None => out.diagnostics.push(diag(
                    "PARQUET_PAGE_INDEX_OUT_OF_BOUNDS",
                    "page index range overflows file offsets",
                    at,
                    u64::MAX,
                )),
            }
        } else if il.contains_key(&li) {
            out.diagnostics.push(diag(
                "PARQUET_PAGE_INDEX_INVALID_RANGE",
                "page index length is present without an offset",
                0,
                0,
            ))
        }
    }
    Ok((
        ColumnChunk {
            row_group: rg,
            column: col,
            file_offset: start,
            data_page_offset: data_page.unwrap_or(0),
            dictionary_page_offset: dict_page,
            compressed_size: len,
            uncompressed_size: ulen.unwrap_or(0),
            encodings: enc,
            compression: codec.unwrap_or_else(|| "UNKNOWN".into()),
        },
        (start, end.unwrap_or(u64::MAX)),
    ))
}
struct ParsedColumnMeta {
    compressed: u64,
    uncompressed: u64,
    encodings: Vec<String>,
    compression: String,
    data_page: u64,
    dictionary_page: Option<u64>,
}
fn parse_column_meta(c: &mut Compact<'_>) -> Result<ParsedColumnMeta, String> {
    let mut last = 0;
    let (mut compressed, mut uncompressed, mut data_page, mut dictionary_page) =
        (None, None, None, None);
    let (mut enc, mut compression) = (Vec::new(), None);
    while let Some((id, t)) = c.field(&mut last)? {
        match id {
            2 => {
                if t != Ty::List {
                    return Err("encodings has wrong type".into());
                }
                let (et, n) = c.list()?;
                if et != Ty::I32 {
                    return Err("encodings have wrong element type".into());
                }
                for _ in 0..n {
                    let v = c.zig()?;
                    enc.push(enum_name(
                        "ENCODING",
                        v,
                        &[
                            "PLAIN",
                            "PLAIN_DICTIONARY",
                            "RLE",
                            "BIT_PACKED",
                            "DELTA_BINARY_PACKED",
                            "DELTA_LENGTH_BYTE_ARRAY",
                            "DELTA_BYTE_ARRAY",
                            "RLE_DICTIONARY",
                            "BYTE_STREAM_SPLIT",
                            "UNKNOWN",
                        ],
                    ))
                }
            }
            4 => {
                let v = c.i64()?;
                if !(0..=7).contains(&v) {
                    return Err("unknown compression codec".into());
                }
                compression = Some(enum_name(
                    "CODEC",
                    v,
                    &[
                        "UNCOMPRESSED",
                        "SNAPPY",
                        "GZIP",
                        "LZO",
                        "BROTLI",
                        "LZ4",
                        "ZSTD",
                        "LZ4_RAW",
                    ],
                ))
            }
            3 | 5 | 9 | 11 => {
                let v = c.i64()?;
                if v < 0 {
                    return Err("negative column size or page offset".into());
                }
                match id {
                    3 => compressed = Some(v as u64),
                    5 => uncompressed = Some(v as u64),
                    9 => data_page = Some(v as u64),
                    11 => dictionary_page = Some(v as u64),
                    _ => {}
                }
            }
            _ => c.skip(t, 0)?,
        }
    }
    Ok(ParsedColumnMeta {
        compressed: compressed.unwrap_or(0),
        uncompressed: uncompressed.unwrap_or(0),
        encodings: enc,
        compression: compression.unwrap_or_else(|| "UNKNOWN".into()),
        data_page: data_page.unwrap_or(0),
        dictionary_page,
    })
}
fn enum_name(prefix: &str, n: i64, names: &[&str]) -> String {
    names
        .get(n as usize)
        .map(|s| (*s).to_string())
        .unwrap_or_else(|| format!("{prefix}_{n}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn check(bytes: Vec<u8>, limits: Limits) -> Report {
        let n = bytes.len() as u64;
        audit_reader_with_limits("fixture".into(), &mut Cursor::new(bytes), n, limits).unwrap()
    }
    #[test]
    fn footer_truncation_and_limits_are_diagnostic() {
        let mut l = Limits::default();
        assert_eq!(
            check(vec![1, 2, 3], l).diagnostics[0].code,
            "PARQUET_TRUNCATED"
        );
        let valid = b"PAR1\0\x01\0\0\0PAR1".to_vec();
        l.max_metadata_bytes = 0;
        assert_eq!(
            check(valid, l).diagnostics[0].code,
            "PARQUET_METADATA_TOO_LARGE"
        );
        l = Limits::default();
        l.max_file_bytes = 1;
        assert_eq!(
            check(b"PAR1\0\x01\0\0\0PAR1".to_vec(), l).diagnostics[0].code,
            "PARQUET_FILE_TOO_LARGE"
        );
    }
    #[test]
    fn malformed_metadata_is_bounded_and_reported() {
        let mut b = b"PAR1\x15\x00\x00\x00".to_vec();
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(b"PAR1");
        assert_eq!(
            check(b, Limits::default()).diagnostics[0].code,
            "PARQUET_MALFORMED_METADATA"
        );
    }
    #[test]
    fn page_framing_reports_truncated_and_malformed_headers() {
        assert_eq!(page_header_len(&[0x15, 0x02]), Err(()));
        assert!(page_header_len(&[0x15, 0x02, 0x15, 0x02, 0x15, 0x00, 0x15, 0x00, 0x00]).is_ok());
    }
}
