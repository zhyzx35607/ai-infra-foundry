const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
const SEEK_MAGIC: [u8; 4] = [0x50, 0x2a, 0x4d, 0x18];

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_frames: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_frames: 100_000,
        }
    }
}

#[derive(Debug)]
pub struct Report {
    pub schema_version: u32,
    pub bytes_scanned: usize,
    pub frames: Vec<Frame>,
    pub seek_table: Option<SeekTable>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug)]
pub struct Frame {
    pub index: usize,
    pub offset: usize,
    pub kind: String,
    pub header_size: usize,
    pub window_size: Option<u64>,
    pub dictionary_id: Option<u64>,
    pub content_size: Option<u64>,
    pub checksum: bool,
    pub blocks: Vec<Block>,
    pub checksum_offset: Option<usize>,
    pub end_offset: usize,
}
#[derive(Debug)]
pub struct Block {
    pub offset: usize,
    pub kind: String,
    pub last: bool,
    pub size: usize,
    pub data_offset: usize,
    pub end_offset: usize,
}
#[derive(Debug)]
pub struct SeekTable {
    pub offset: usize,
    pub entries: Vec<SeekEntry>,
    pub checksum: bool,
    pub end_offset: usize,
}
#[derive(Debug)]
pub struct SeekEntry {
    pub compressed_size: u32,
    pub decompressed_size: u32,
    pub checksum: bool,
}
#[derive(Debug)]
pub struct Diagnostic {
    pub classification: String,
    pub offset: usize,
    pub message: String,
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
impl Report {
    pub fn to_json(&self) -> String {
        let frames=self.frames.iter().map(|f| format!("{{\"index\":{},\"offset\":{},\"kind\":{},\"header_size\":{},\"window_size\":{},\"dictionary_id\":{},\"content_size\":{},\"checksum\":{},\"blocks\":[{}],\"checksum_offset\":{},\"end_offset\":{}}}",f.index,f.offset,quoted(&f.kind),f.header_size,opt(f.window_size),opt(f.dictionary_id),opt(f.content_size),f.checksum,f.blocks.iter().map(|b|format!("{{\"offset\":{},\"kind\":{},\"last\":{},\"size\":{},\"data_offset\":{},\"end_offset\":{}}}",b.offset,quoted(&b.kind),b.last,b.size,b.data_offset,b.end_offset)).collect::<Vec<_>>().join(","),opt(f.checksum_offset),f.end_offset)).collect::<Vec<_>>().join(",");
        let seek = self
            .seek_table
            .as_ref()
            .map(|s| {
                format!(
                    "{{\"offset\":{},\"entries\":[{}],\"checksum\":{},\"end_offset\":{}}}",
                    s.offset,
                    s.entries
                        .iter()
                        .map(|e| format!(
                            "{{\"compressed_size\":{},\"decompressed_size\":{},\"checksum\":{}}}",
                            e.compressed_size, e.decompressed_size, e.checksum
                        ))
                        .collect::<Vec<_>>()
                        .join(","),
                    s.checksum,
                    s.end_offset
                )
            })
            .unwrap_or_else(|| "null".into());
        let ds = self
            .diagnostics
            .iter()
            .map(|d| {
                format!(
                    "{{\"classification\":{},\"offset\":{},\"message\":{}}}",
                    quoted(&d.classification),
                    d.offset,
                    quoted(&d.message)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("{{\"schema_version\":{},\"bytes_scanned\":{},\"frames\":[{}],\"seek_table\":{},\"diagnostics\":[{}]}}",self.schema_version,self.bytes_scanned,frames,seek,ds)
    }
}
fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "null".into())
}

fn diag(ds: &mut Vec<Diagnostic>, class: &str, at: usize, msg: impl Into<String>) {
    ds.push(Diagnostic {
        classification: class.into(),
        offset: at,
        message: msg.into(),
    });
}
fn le(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .enumerate()
        .fold(0, |v, (i, b)| v | ((*b as u64) << (8 * i)))
}
fn need(data: &[u8], pos: usize, n: usize) -> bool {
    pos.checked_add(n).is_some_and(|end| end <= data.len())
}

pub fn inspect(data: &[u8], limits: Limits) -> Report {
    let input_len = data.len();
    let mut r = Report {
        schema_version: 1,
        bytes_scanned: input_len.min(limits.max_bytes),
        frames: vec![],
        seek_table: None,
        diagnostics: vec![],
    };
    let data = &data[..r.bytes_scanned];
    let mut p = 0;
    while p < data.len() {
        if r.frames.len() >= limits.max_frames {
            diag(
                &mut r.diagnostics,
                "frame_limit_exceeded",
                p,
                "configured frame limit reached",
            );
            break;
        }
        if !need(data, p, 4) {
            diag(
                &mut r.diagnostics,
                "truncated_magic",
                p,
                "incomplete frame magic",
            );
            break;
        }
        let magic = &data[p..p + 4];
        let seek_start = data.len() >= 9 && data[data.len() - 4..] == SEEK_MAGIC && {
            let footer = data.len() - 9;
            let count = le(&data[footer..footer + 4]) as usize;
            let size = if data[footer + 4] & 0x80 != 0 { 12 } else { 8 };
            count.checked_mul(size).and_then(|n| footer.checked_sub(n)) == Some(p)
        };
        if seek_start {
            match parse_seek(data, p, &r.frames) {
                Ok((table, end)) => {
                    r.seek_table = Some(table);
                    p = end;
                    if p < data.len() {
                        diag(
                            &mut r.diagnostics,
                            "trailing_bytes",
                            p,
                            "bytes follow seek table",
                        );
                    }
                    break;
                }
                Err((c, o, m)) => {
                    diag(&mut r.diagnostics, c, o, m);
                    break;
                }
            }
        }
        if magic[0] == 0x50
            && magic[1] == 0x2a
            && magic[2] == 0x4d
            && (0x18..=0x1f).contains(&magic[3])
        {
            if !need(data, p, 8) {
                diag(
                    &mut r.diagnostics,
                    "truncated_skippable_header",
                    p,
                    "incomplete skippable-frame header",
                );
                break;
            }
            let n = le(&data[p + 4..p + 8]) as usize;
            let Some(end) = p.checked_add(8).and_then(|x| x.checked_add(n)) else {
                diag(
                    &mut r.diagnostics,
                    "invalid_size",
                    p,
                    "skippable frame size overflow",
                );
                break;
            };
            if end > data.len() {
                diag(
                    &mut r.diagnostics,
                    "truncated_skippable_frame",
                    p,
                    "skippable payload exceeds input",
                );
                break;
            }
            r.frames.push(Frame {
                index: r.frames.len(),
                offset: p,
                kind: "skippable".into(),
                header_size: 8,
                window_size: None,
                dictionary_id: None,
                content_size: None,
                checksum: false,
                blocks: vec![],
                checksum_offset: None,
                end_offset: end,
            });
            p = end;
            continue;
        }
        if magic != MAGIC {
            diag(
                &mut r.diagnostics,
                "trailing_bytes",
                p,
                format!("unrecognized bytes at offset {p}"),
            );
            break;
        }
        match parse_frame(data, p, r.frames.len()) {
            Ok((f, end)) => {
                if f.dictionary_id.is_some_and(|id| id != 0) {
                    diag(
                        &mut r.diagnostics,
                        "unsupported_dictionary",
                        p + 5,
                        "frame references a dictionary; payload interpretation is unsupported",
                    );
                }
                r.frames.push(f);
                p = end
            }
            Err((c, o, m)) => {
                diag(&mut r.diagnostics, c, o, m);
                break;
            }
        }
    }
    if r.bytes_scanned < input_len {
        diag(
            &mut r.diagnostics,
            "byte_limit_exceeded",
            r.bytes_scanned,
            "input exceeds configured byte limit",
        );
    }
    r
}

fn parse_frame(
    d: &[u8],
    start: usize,
    index: usize,
) -> Result<(Frame, usize), (&'static str, usize, String)> {
    let fail = |c, o, m: &str| Err((c, o, m.to_string()));
    if !need(d, start, 5) {
        return fail("truncated_header", start, "frame descriptor is incomplete");
    }
    let desc = d[start + 4];
    let fcs_flag = desc >> 6;
    let single = desc & 0x20 != 0;
    let reserved = desc & 0x18;
    let checksum = desc & 4 != 0;
    let dict_flag = desc & 3;
    if reserved != 0 {
        return fail("reserved_bits", start + 4, "reserved descriptor bit is set");
    }
    let mut p = start + 5;
    let window = if single {
        None
    } else {
        if !need(d, p, 1) {
            return fail("truncated_header", p, "window descriptor is incomplete");
        }
        let wd = d[p];
        p += 1;
        let log = 10u32 + (wd >> 3) as u32;
        let base = 1u64.checked_shl(log).unwrap_or(u64::MAX);
        Some(base + (base / 8) * (wd & 7) as u64)
    };
    let dict_size = [0, 1, 2, 4][dict_flag as usize];
    if !need(d, p, dict_size) {
        return fail("truncated_header", p, "dictionary id is incomplete");
    }
    let dictionary_id = if dict_size == 0 {
        None
    } else {
        Some(le(&d[p..p + dict_size]))
    };
    p += dict_size;
    let fcs_size = match fcs_flag {
        0 => {
            if single {
                1
            } else {
                0
            }
        }
        1 => 2,
        2 => 4,
        _ => 8,
    };
    if !need(d, p, fcs_size) {
        return fail("truncated_header", p, "content size is incomplete");
    }
    let content = if fcs_size == 0 {
        None
    } else {
        let raw = le(&d[p..p + fcs_size]);
        Some(if fcs_flag == 1 { raw + 256 } else { raw })
    };
    p += fcs_size;
    let header_size = p - start;
    let mut blocks = vec![];
    loop {
        if !need(d, p, 3) {
            return fail("truncated_block_header", p, "block header is incomplete");
        }
        let h = le(&d[p..p + 3]) as u32;
        let last = h & 1 != 0;
        let typ = (h >> 1) & 3;
        let size = (h >> 3) as usize;
        if typ == 3 {
            return fail("reserved_block_type", p, "reserved block type 3");
        }
        let stored = if typ == 1 { 1 } else { size };
        if typ == 1 && size > 128 * 1024 {
            return fail(
                "invalid_size",
                p,
                "RLE block regenerated size exceeds 128 KiB",
            );
        }
        if size > 128 * 1024 {
            return fail("invalid_size", p, "block exceeds 128 KiB");
        }
        let data_offset = p + 3;
        let Some(end) = data_offset.checked_add(stored) else {
            return fail("invalid_size", p, "block size overflow");
        };
        if end > d.len() {
            return fail("truncated_block", p, "block payload exceeds input");
        }
        blocks.push(Block {
            offset: p,
            kind: match typ {
                0 => "raw",
                1 => "rle",
                _ => "compressed",
            }
            .into(),
            last,
            size,
            data_offset,
            end_offset: end,
        });
        p = end;
        if last {
            break;
        }
    }
    let checksum_offset = if checksum { Some(p) } else { None };
    if checksum {
        if !need(d, p, 4) {
            return fail("truncated_checksum", p, "frame checksum is incomplete");
        }
        p += 4;
    }
    Ok((
        Frame {
            index,
            offset: start,
            kind: "data".into(),
            header_size,
            window_size: window,
            dictionary_id,
            content_size: content,
            checksum,
            blocks,
            checksum_offset,
            end_offset: p,
        },
        p,
    ))
}

fn parse_seek(
    d: &[u8],
    start: usize,
    frames: &[Frame],
) -> Result<(SeekTable, usize), (&'static str, usize, String)> {
    let fail = |c, o, m: &str| Err((c, o, m.to_string()));
    if start < 8 || !need(d, start, 9) {
        return fail(
            "truncated_seek_table",
            start,
            "seek-table footer is incomplete",
        );
    }
    let footer = d.len() - 9;
    let count = le(&d[footer..footer + 4]) as usize;
    let descriptor = d[footer + 4];
    if descriptor & 0x7f != 0 {
        return fail(
            "reserved_bits",
            footer + 4,
            "seek-table descriptor reserved bits are set",
        );
    }
    let checksum = descriptor & 0x80 != 0;
    let entry_size = if checksum { 12 } else { 8 };
    if count != frames.len() {
        return fail(
            "invalid_seek_table",
            footer,
            "seek-table entry count differs from parsed frame count",
        );
    }
    let Some(entries_bytes) = count.checked_mul(entry_size) else {
        return fail("invalid_size", footer, "seek-table entry count overflow");
    };
    let Some(expected_start) = footer.checked_sub(entries_bytes) else {
        return fail(
            "invalid_size",
            footer,
            "seek-table entries exceed preceding data",
        );
    };
    if expected_start != start {
        return fail(
            "invalid_seek_table",
            footer,
            "seek-table entry count does not match preceding frames",
        );
    }
    if !need(d, expected_start, entries_bytes + 9) {
        return fail(
            "truncated_seek_table",
            expected_start,
            "seek-table entries are incomplete",
        );
    }
    let mut entries = Vec::with_capacity(count.min(1_000_000));
    let mut q = expected_start;
    for _ in 0..count {
        let c = le(&d[q..q + 4]) as u32;
        let u = le(&d[q + 4..q + 8]) as u32;
        entries.push(SeekEntry {
            compressed_size: c,
            decompressed_size: u,
            checksum,
        });
        q += entry_size;
    }
    for (entry, frame) in entries.iter().zip(frames) {
        if entry.compressed_size as usize != frame.end_offset - frame.offset {
            return fail(
                "invalid_seek_table",
                expected_start,
                "compressed size differs from frame boundary",
            );
        }
    }
    Ok((
        SeekTable {
            offset: expected_start,
            entries,
            checksum,
            end_offset: d.len(),
        },
        d.len(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(desc: u8, body: &[u8]) -> Vec<u8> {
        let mut v = MAGIC.to_vec();
        v.push(desc);
        v.extend_from_slice(body);
        v
    }
    #[test]
    fn parses_concat_offsets_and_checksum_without_decompressing() {
        let mut b = frame(0x20, &[0, 9, 0, 0, 0xaa]);
        b.extend(frame(0x24, &[0, 9, 0, 0, 0xbb, 1, 2, 3, 4]));
        let r = inspect(&b, Limits::default());
        assert_eq!(r.frames.len(), 2);
        assert_eq!(r.frames[1].offset, 10);
        assert_eq!(r.frames[1].checksum_offset, Some(20));
    }
    #[test]
    fn bounded_malformed_and_stable_json() {
        let b = frame(0x18, &[0, 0, 1]);
        let a = inspect(
            &b,
            Limits {
                max_bytes: 8,
                max_frames: 2,
            },
        )
        .to_json();
        let z = inspect(
            &b,
            Limits {
                max_bytes: 8,
                max_frames: 2,
            },
        )
        .to_json();
        assert_eq!(a, z);
        assert_eq!(
            inspect(&b, Limits::default()).diagnostics[0].classification,
            "reserved_bits"
        );
        assert!(
            inspect(
                &b,
                Limits {
                    max_bytes: 8,
                    max_frames: 2
                }
            )
            .bytes_scanned
                <= 8
        );
    }
    #[test]
    fn parses_seek_table_and_checks_frame_size() {
        let f = frame(0x20, &[0, 9, 0, 0, 0xaa]);
        let mut b = f.clone();
        b.extend_from_slice(&[
            10, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0x50, 0x2a, 0x4d, 0x18,
        ]);
        let r = inspect(&b, Limits::default());
        assert_eq!(
            r.seek_table.as_ref().unwrap().entries[0].compressed_size,
            10
        );
        assert!(r.diagnostics.is_empty());
        let mut bad = b.clone();
        bad[10] = 9;
        assert_eq!(
            inspect(&bad, Limits::default()).diagnostics[0].classification,
            "invalid_seek_table"
        );
    }
}
