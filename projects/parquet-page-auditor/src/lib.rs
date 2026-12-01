use serde::Serialize;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

pub const MAX_FOOTER_BYTES: usize = 16 * 1024 * 1024;
const MAGIC: &[u8; 4] = b"PAR1";

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: String,
    pub message: String,
    pub start: u64,
    pub end: u64,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub file: String,
    pub file_size: u64,
    pub footer_start: Option<u64>,
    pub row_groups: usize,
    pub columns: usize,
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
    let path = path.as_ref();
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    audit_reader(path.display().to_string(), &mut f, size)
}
pub fn audit_reader<R: Read + Seek>(
    name: String,
    r: &mut R,
    size: u64,
) -> Result<Report, AuditError> {
    let mut report = Report {
        file: name,
        file_size: size,
        footer_start: None,
        row_groups: 0,
        columns: 0,
        diagnostics: vec![],
    };
    if size < 12 {
        report.diagnostics.push(diag(
            "PARQUET_TRUNCATED",
            "file is too short for Parquet header and footer",
            0,
            size,
        ));
        return Ok(report);
    }
    r.seek(SeekFrom::Start(0))?;
    let mut magic = [0; 4];
    r.read_exact(&mut magic)?;
    if &magic != MAGIC {
        report.diagnostics.push(diag(
            "PARQUET_BAD_HEADER_MAGIC",
            "missing PAR1 header",
            0,
            4,
        ));
        return Ok(report);
    }
    r.seek(SeekFrom::End(-8))?;
    let mut tail = [0; 8];
    r.read_exact(&mut tail)?;
    if &tail[4..] != MAGIC {
        report.diagnostics.push(diag(
            "PARQUET_BAD_FOOTER_MAGIC",
            "missing PAR1 footer magic",
            size - 4,
            size,
        ));
        return Ok(report);
    }
    let len = u32::from_le_bytes(tail[..4].try_into().unwrap()) as usize;
    if len > MAX_FOOTER_BYTES {
        report.diagnostics.push(diag(
            "PARQUET_FOOTER_TOO_LARGE",
            format!("footer length {len} exceeds limit {MAX_FOOTER_BYTES}"),
            size - 8,
            size - 4,
        ));
        return Ok(report);
    }
    let start = match size.checked_sub(8).and_then(|v| v.checked_sub(len as u64)) {
        Some(v) => v,
        None => {
            report.diagnostics.push(diag(
                "PARQUET_FOOTER_OUT_OF_BOUNDS",
                "footer length exceeds file bounds",
                size - 8,
                size - 4,
            ));
            return Ok(report);
        }
    };
    if start < 4 {
        report.diagnostics.push(diag(
            "PARQUET_FOOTER_OUT_OF_BOUNDS",
            "footer overlaps file header",
            start,
            size - 8,
        ));
        return Ok(report);
    }
    report.footer_start = Some(start);
    let mut bytes = vec![0; len];
    r.seek(SeekFrom::Start(start))?;
    r.read_exact(&mut bytes)?;
    match parse_metadata(&bytes, start, size, &mut report) {
        Ok(()) => {}
        Err(e) => report
            .diagnostics
            .push(diag("PARQUET_MALFORMED_METADATA", e, start, size - 8)),
    }
    Ok(report)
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
            let d = self.zig()?;
            i16::try_from(*last as i64 + d).map_err(|_| "field id overflow")?
        } else {
            *last + (h >> 4) as i16
        };
        *last = id;
        Ok(Some((id, Self::ty(h & 15)?)))
    }
    fn skip(&mut self, t: Ty, depth: u8) -> Result<(), String> {
        if depth > 64 {
            return Err("nested metadata depth limit".into());
        }
        match t {
            Ty::Bool => {
                self.byte()?;
            }
            Ty::I8 => {
                self.byte()?;
            }
            Ty::I16 | Ty::I32 | Ty::I64 => {
                self.var()?;
            }
            Ty::Double => {
                for _ in 0..8 {
                    self.byte()?;
                }
            }
            Ty::Binary => {
                let n = self.var()? as usize;
                self.take(n)?;
            }
            Ty::Struct => {
                let mut last = 0;
                while let Some((_, t)) = self.field(&mut last)? {
                    self.skip(t, depth + 1)?
                }
            }
            Ty::List | Ty::Set => {
                let h = self.byte()?;
                let n = if h >> 4 == 15 {
                    self.var()? as usize
                } else {
                    (h >> 4) as usize
                };
                let t = Self::ty(h & 15)?;
                if n > 1_000_000 {
                    return Err("list item limit exceeded".into());
                }
                for _ in 0..n {
                    self.skip(t, depth + 1)?
                }
            }
            Ty::Map => {
                let n = self.var()? as usize;
                if n > 1_000_000 {
                    return Err("map item limit exceeded".into());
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
        let n = if h >> 4 == 15 {
            self.var()? as usize
        } else {
            (h >> 4) as usize
        };
        if n > 1_000_000 {
            return Err("list item limit exceeded".into());
        }
        Ok((Self::ty(h & 15)?, n))
    }
}
fn parse_metadata(b: &[u8], base: u64, file_size: u64, out: &mut Report) -> Result<(), String> {
    let mut c = Compact { b, p: 0 };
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
                for _ in 0..n {
                    parse_row_group(&mut c, base, file_size, out)?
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
    out: &mut Report,
) -> Result<(), String> {
    let mut last = 0;
    let mut chunks = Vec::<(u64, u64)>::new();
    while let Some((id, t)) = c.field(&mut last)? {
        match id {
            1 => {
                let (et, n) = c.list()?;
                if t != Ty::List || et != Ty::Struct {
                    return Err("columns has wrong type".into());
                }
                out.columns = out.columns.saturating_add(n);
                for _ in 0..n {
                    chunks.push(parse_column(c, base, size, out)?)
                }
            }
            _ => c.skip(t, 0)?,
        }
    }
    chunks.sort_unstable();
    for w in chunks.windows(2) {
        if w[1].0 < w[0].1 {
            out.diagnostics.push(diag(
                "PARQUET_OVERLAPPING_CHUNKS",
                "column chunk byte ranges overlap",
                w[1].0,
                w[0].1.min(w[1].1),
            ))
        }
    }
    Ok(())
}
fn parse_column(
    c: &mut Compact<'_>,
    base: u64,
    size: u64,
    out: &mut Report,
) -> Result<(u64, u64), String> {
    let mut last = 0;
    let (mut off, mut clen, mut ulen) = (None, None, None);
    let mut indexes = Vec::new();
    while let Some((id, t)) = c.field(&mut last)? {
        match id {
            3 => {
                if t != Ty::Struct {
                    return Err("meta_data has wrong type".into());
                }
                let (a, b) = parse_column_meta(c)?;
                if let Some(x) = off {
                    let _ = x;
                }
                off = Some(a);
                clen = Some(b.0);
                ulen = Some(b.1)
            }
            4..=7 => {
                if t != Ty::I64 {
                    return Err("page index reference has wrong type".into());
                }
                let v = c.i64()?;
                if v < 0 {
                    return Err("negative page index reference".into());
                }
                indexes.push((id, v as u64));
            }
            _ => c.skip(t, 0)?,
        }
    }
    let start = off.unwrap_or(0);
    let len = clen.unwrap_or(0);
    let end = start.checked_add(len);
    if end.is_none() || end.is_some_and(|end| end > size) {
        out.diagnostics.push(diag(
            "PARQUET_CHUNK_OUT_OF_BOUNDS",
            "column chunk range overflows or exceeds file size",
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
    let mut index_offsets = std::collections::HashMap::new();
    let mut index_lengths = std::collections::HashMap::new();
    for (id, value) in indexes {
        if id == 4 || id == 6 {
            index_offsets.insert(id, value);
        } else {
            index_lengths.insert(id, value);
        }
    }
    for (offset_id, length_id) in [(4, 5), (6, 7)] {
        if let Some(&at) = index_offsets.get(&offset_id) {
            let index_len = index_lengths.get(&length_id).copied().unwrap_or(1);
            match at.checked_add(index_len) {
                Some(end) if at > base && end <= size => {}
                Some(end) => out.diagnostics.push(diag(
                    "PARQUET_PAGE_INDEX_OUT_OF_BOUNDS",
                    "page index range overlaps footer or exceeds file size",
                    at,
                    end,
                )),
                None => out.diagnostics.push(diag(
                    "PARQUET_PAGE_INDEX_OUT_OF_BOUNDS",
                    "page index range overflows file offsets",
                    at,
                    u64::MAX,
                )),
            }
        } else if index_lengths.contains_key(&length_id) {
            out.diagnostics.push(diag(
                "PARQUET_PAGE_INDEX_INVALID_RANGE",
                "page index length is present without an offset",
                0,
                0,
            ));
        }
    }
    Ok((start, end.unwrap_or(u64::MAX)))
}
type ColumnMeta = (u64, u64);
fn parse_column_meta(c: &mut Compact<'_>) -> Result<(u64, ColumnMeta), String> {
    let mut last = 0;
    let (mut compressed, mut uncompressed) = (None, None);
    let mut data_off = None;
    while let Some((id, t)) = c.field(&mut last)? {
        match id {
            2 => {
                let (et, n) = c.list()?;
                if t != Ty::List || et != Ty::I32 {
                    return Err("encodings has wrong type".into());
                }
                for _ in 0..n {
                    let e = c.zig()?;
                    if !(0..=9).contains(&e) {
                        return Err("unknown encoding value".into());
                    }
                }
            }
            3 | 5 => {
                let v = c.i64()?;
                if v < 0 {
                    return Err("negative column size".into());
                }
                if id == 3 {
                    compressed = Some(v as u64)
                } else {
                    uncompressed = Some(v as u64)
                }
            }
            9..=11 => {
                let v = c.i64()?;
                if v < 0 {
                    return Err("negative data page offset".into());
                }
                if id == 9 {
                    data_off = Some(v as u64)
                }
            }
            _ => c.skip(t, 0)?,
        }
    }
    Ok((
        data_off.unwrap_or(0),
        (compressed.unwrap_or(0), uncompressed.unwrap_or(0)),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn check(bytes: Vec<u8>) -> Report {
        let n = bytes.len() as u64;
        audit_reader("fixture".into(), &mut Cursor::new(bytes), n).unwrap()
    }
    #[test]
    fn bounded_footer_cases_have_stable_codes() {
        let good = vec![
            b'P', b'A', b'R', b'1', 0, 1, 0, 0, 0, b'P', b'A', b'R', b'1',
        ];
        let r = check(good);
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
        assert_eq!(r.footer_start, Some(4));
        assert_eq!(
            check(vec![1, 2, 3]).diagnostics[0].code,
            "PARQUET_TRUNCATED"
        );
        let mut huge = vec![b'P', b'A', b'R', b'1'];
        huge.extend_from_slice(&[0; 8]);
        huge.extend_from_slice(&(u32::MAX).to_le_bytes());
        huge.extend_from_slice(b"PAR1");
        assert_eq!(check(huge).diagnostics[0].code, "PARQUET_FOOTER_TOO_LARGE");
        let mut bad = vec![b'P', b'A', b'R', b'1', 0x15, 0x00, 0x15, 0x00];
        bad.extend_from_slice(&(4u32).to_le_bytes());
        bad.extend_from_slice(b"PAR1");
        let r = check(bad);
        assert!(!r.diagnostics.is_empty());
    }
}
