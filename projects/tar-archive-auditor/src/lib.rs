use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};

const BLOCK: usize = 512;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_entries: u64,
    pub max_expanded_bytes: u64,
    pub max_metadata_bytes: u64,
    pub max_path_bytes: usize,
    pub max_path_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_expanded_bytes: 1 << 40,
            max_metadata_bytes: 1 << 20,
            max_path_bytes: 4096,
            max_path_depth: 128,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub valid: bool,
    pub entries: Vec<Entry>,
    pub extraction_plan: Vec<Entry>,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub path: String,
    pub kind: String,
    pub size: u64,
    pub link_target: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub code: String,
    pub path: Option<String>,
    pub message: String,
}

fn finding(
    findings: &mut Vec<Finding>,
    code: &str,
    path: Option<&str>,
    message: impl Into<String>,
) {
    findings.push(Finding {
        code: code.into(),
        path: path.map(str::to_owned),
        message: message.into(),
    });
}

fn field(block: &[u8], start: usize, end: usize) -> String {
    let bytes = &block[start..end];
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn number(bytes: &[u8]) -> io::Result<u64> {
    if bytes.first().is_some_and(|b| b & 0x80 != 0) {
        let mut value = u64::from(bytes[0] & 0x7f);
        for byte in &bytes[1..] {
            value = value
                .checked_mul(256)
                .and_then(|n| n.checked_add(u64::from(*byte)))
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "numeric overflow"))?;
        }
        return Ok(value);
    }
    let text = bytes
        .iter()
        .copied()
        .skip_while(|b| *b == 0 || *b == b' ')
        .take_while(|b| *b != 0 && *b != b' ')
        .collect::<Vec<_>>();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(
        std::str::from_utf8(&text)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid octal"))?,
        8,
    )
    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid octal"))
}

fn read_block<R: Read>(reader: &mut R) -> io::Result<Option<[u8; BLOCK]>> {
    let mut block = [0u8; BLOCK];
    let mut read = 0;
    while read < BLOCK {
        match reader.read(&mut block[read..])? {
            0 if read == 0 => return Ok(None),
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated TAR block",
                ))
            }
            n => read += n,
        }
    }
    Ok(Some(block))
}

fn skip<R: Read>(reader: &mut R, size: u64) -> io::Result<()> {
    let padding = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
    let mut remaining = size
        .checked_add(padding)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "size overflow"))?;
    let mut buf = [0u8; 8192];
    while remaining > 0 {
        let amount = remaining.min(buf.len() as u64) as usize;
        reader.read_exact(&mut buf[..amount])?;
        remaining -= amount as u64;
    }
    Ok(())
}

fn normalize_path(path: &str) -> Result<String, &'static str> {
    if path.starts_with('/') || path.starts_with('\\') || path.as_bytes().get(1) == Some(&b':') {
        return Err("absolute path");
    }
    let normalized = path.replace('\\', "/");
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err("path traversal"),
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err("empty destination path");
    }
    Ok(parts.join("/"))
}

fn normalize_link(path: &str, target: &str, hard: bool) -> Result<String, &'static str> {
    if target.starts_with('/')
        || target.starts_with('\\')
        || target.as_bytes().get(1) == Some(&b':')
    {
        return Err("absolute link target");
    }
    let mut parts: Vec<String> = if hard {
        Vec::new()
    } else {
        path.rsplit_once('/')
            .map(|(parent, _)| parent.split('/').map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let normalized = target.replace('\\', "/");
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err("link target escapes archive root");
                }
            }
            _ => parts.push(part.to_owned()),
        }
    }
    if parts.is_empty() {
        return Err("empty link target");
    }
    Ok(parts.join("/"))
}

fn parse_pax(data: &[u8]) -> io::Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    let mut offset = 0;
    while offset < data.len() {
        let space = data[offset..]
            .iter()
            .position(|b| *b == b' ')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed PAX record"))?
            + offset;
        let length = std::str::from_utf8(&data[offset..space])
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed PAX length"))?;
        let end = offset
            .checked_add(length)
            .filter(|end| *end <= data.len() && *end > space)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "PAX record exceeds metadata")
            })?;
        let record = &data[space + 1..end];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        let equal = record
            .iter()
            .position(|b| *b == b'=')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed PAX key"))?;
        values.insert(
            String::from_utf8_lossy(&record[..equal]).into_owned(),
            String::from_utf8_lossy(&record[equal + 1..]).into_owned(),
        );
        offset = end;
    }
    Ok(values)
}

pub fn inspect<R: Read>(mut reader: R, limits: &Limits) -> io::Result<Report> {
    let mut entries = Vec::new();
    let mut plan = Vec::new();
    let mut findings = Vec::new();
    let mut paths = BTreeSet::new();
    let mut previous_kind = BTreeMap::<String, String>::new();
    let mut pending_pax = BTreeMap::new();
    let mut long_name = None;
    let mut long_link = None;
    let mut expanded = 0u64;
    let mut metadata = 0u64;
    let mut zero_blocks = 0;
    while let Some(block) = read_block(&mut reader)? {
        if block.iter().all(|byte| *byte == 0) {
            zero_blocks += 1;
            if zero_blocks == 2 {
                break;
            }
            continue;
        }
        if zero_blocks > 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "nonzero data after TAR end marker",
            ));
        }
        let stored = number(&block[148..156])?;
        let checksum: u64 = block
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u64::from(*b)
                }
            })
            .sum();
        if stored != checksum {
            finding(
                &mut findings,
                "checksum_mismatch",
                None,
                "header checksum does not match",
            );
            return Ok(Report {
                valid: false,
                entries,
                extraction_plan: plan,
                findings,
            });
        }
        let mut name = field(&block, 0, 100);
        let prefix = field(&block, 345, 500);
        if !prefix.is_empty() {
            name = format!("{prefix}/{name}");
        }
        let kind = block[156] as char;
        let size = number(&block[124..136])?;
        if matches!(kind, 'x' | 'g' | 'L' | 'K') {
            metadata = metadata
                .checked_add(size)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "metadata overflow"))?;
            if metadata > limits.max_metadata_bytes {
                finding(
                    &mut findings,
                    "metadata_limit",
                    None,
                    "metadata byte limit exceeded",
                );
                break;
            }
            if matches!(kind, 'g' | 'L' | 'K') {
                finding(
                    &mut findings,
                    "unsupported_extension",
                    Some(&name),
                    format!("extension type {kind:?} is unsupported"),
                );
            }
            let size_usize = usize::try_from(size)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "metadata too large"))?;
            let mut data = vec![0; size_usize];
            reader.read_exact(&mut data)?;
            let pad = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
            if pad > 0 {
                let mut padding = vec![0; pad as usize];
                reader.read_exact(&mut padding)?;
            }
            match kind {
                'x' => pending_pax.extend(parse_pax(&data)?),
                'g' => finding(
                    &mut findings,
                    "unsupported_global_pax",
                    None,
                    "global PAX metadata is unsupported",
                ),
                'L' => {
                    long_name = Some(
                        String::from_utf8_lossy(&data)
                            .trim_end_matches('\0')
                            .to_owned(),
                    )
                }
                'K' => {
                    long_link = Some(
                        String::from_utf8_lossy(&data)
                            .trim_end_matches('\0')
                            .to_owned(),
                    )
                }
                _ => {}
            }
            continue;
        }
        if entries.len() as u64 >= limits.max_entries {
            finding(
                &mut findings,
                "entry_limit",
                None,
                "entry count limit exceeded",
            );
            break;
        }
        if let Some(value) = pending_pax.remove("path") {
            name = value;
        }
        if let Some(value) = long_name.take() {
            name = value;
        }
        let link = pending_pax
            .remove("linkpath")
            .or_else(|| long_link.take())
            .or_else(|| {
                let value = field(&block, 157, 257);
                (!value.is_empty()).then_some(value)
            });
        let size = pending_pax
            .remove("size")
            .and_then(|v| v.parse().ok())
            .unwrap_or(size);
        let sparse = pending_pax.keys().any(|k| k.starts_with("GNU.sparse"))
            || pending_pax.contains_key("SCHILY.realsize");
        if sparse {
            finding(
                &mut findings,
                "unsupported_sparse",
                Some(&name),
                "sparse metadata is unsupported",
            );
        }
        if pending_pax.keys().any(|k| {
            k != "mtime" && k != "uid" && k != "gid" && k != "uname" && k != "gname" && k != "size"
        }) {
            finding(
                &mut findings,
                "unsupported_pax",
                Some(&name),
                "unsupported PAX metadata key",
            );
        }
        pending_pax.clear();
        if name.len() > limits.max_path_bytes || name.split('/').count() > limits.max_path_depth {
            finding(
                &mut findings,
                "path_limit",
                Some(&name),
                "path length or nesting limit exceeded",
            );
        }
        let normalized = match normalize_path(&name) {
            Ok(path) => path,
            Err(reason) => {
                finding(&mut findings, "unsafe_path", Some(&name), reason);
                name.clone()
            }
        };
        let kind_name = match kind {
            '0' | '\0' | '7' => "file",
            '5' => "directory",
            '2' => "symlink",
            '1' => "hardlink",
            _ => "unsupported",
        }
        .to_string();
        let mut safe = !matches!(kind_name.as_str(), "unsupported")
            && !sparse
            && !matches!(kind, 'L' | 'K' | 'g')
            && normalized == name
            && name.len() <= limits.max_path_bytes
            && name.split('/').count() <= limits.max_path_depth;
        let safe_link = if matches!(kind_name.as_str(), "symlink" | "hardlink") {
            match link.as_deref() {
                Some(target) => {
                    match normalize_link(&normalized, target, kind_name == "hardlink") {
                        Ok(destination)
                            if kind_name != "hardlink" || paths.contains(&destination) =>
                        {
                            true
                        }
                        Ok(_) => {
                            finding(
                                &mut findings,
                                "unresolved_hardlink",
                                Some(&name),
                                "hard link target must reference an earlier archive entry",
                            );
                            false
                        }
                        Err(reason) => {
                            finding(&mut findings, "unsafe_link", Some(&name), reason);
                            false
                        }
                    }
                }
                None => {
                    finding(
                        &mut findings,
                        "unsafe_link",
                        Some(&name),
                        "link target is missing",
                    );
                    false
                }
            }
        } else {
            true
        };
        safe &= safe_link;
        if !safe && kind_name == "unsupported" {
            finding(
                &mut findings,
                "unsupported_type",
                Some(&name),
                format!("TAR type {:?} is unsupported", kind),
            );
        }
        if !paths.insert(normalized.clone()) {
            finding(
                &mut findings,
                "duplicate_path",
                Some(&normalized),
                "destination appears more than once",
            );
            safe = false;
        }
        if let Some(existing) = previous_kind.get(&normalized) {
            if existing != "directory" || kind_name != "directory" {
                finding(
                    &mut findings,
                    "conflicting_path",
                    Some(&normalized),
                    "destination conflicts with an earlier entry",
                );
                safe = false;
            }
        }
        if kind_name != "directory" {
            for parent in normalized
                .split('/')
                .scan(String::new(), |path, part| {
                    if !path.is_empty() {
                        path.push('/');
                    }
                    path.push_str(part);
                    Some(path.clone())
                })
                .take(normalized.split('/').count().saturating_sub(1))
            {
                if previous_kind
                    .get(&parent)
                    .is_some_and(|kind| kind != "directory")
                {
                    finding(
                        &mut findings,
                        "parent_conflict",
                        Some(&normalized),
                        "a parent destination is not a directory",
                    );
                    safe = false;
                }
            }
        }
        previous_kind.insert(normalized.clone(), kind_name.clone());
        expanded = expanded
            .checked_add(size)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "expanded size overflow"))?;
        if expanded > limits.max_expanded_bytes {
            finding(
                &mut findings,
                "expanded_limit",
                Some(&name),
                "expanded byte limit exceeded",
            );
            safe = false;
        }
        let entry = Entry {
            path: normalized,
            kind: kind_name,
            size,
            link_target: link,
        };
        entries.push(entry.clone());
        if safe {
            plan.push(entry);
        }
        if expanded > limits.max_expanded_bytes {
            break;
        }
        skip(&mut reader, size)?;
    }
    Ok(Report {
        valid: findings.is_empty(),
        entries,
        extraction_plan: plan,
        findings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn archive(entries: &[(&str, u64, u8, &str)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (path, size, kind, link) in entries {
            let mut h = [0u8; BLOCK];
            h[..path.len()].copy_from_slice(path.as_bytes());
            h[100..108].copy_from_slice(b"0000644\0");
            h[108..116].copy_from_slice(b"0000000\0");
            h[116..124].copy_from_slice(b"0000000\0");
            let octal = format!("{:011o}\0", size);
            h[124..136].copy_from_slice(octal.as_bytes());
            h[136..148].copy_from_slice(b"00000000000\0");
            h[148..156].fill(b' ');
            h[156] = *kind;
            h[157..157 + link.len()].copy_from_slice(link.as_bytes());
            h[257..263].copy_from_slice(b"ustar\0");
            let sum: u64 = h.iter().map(|b| u64::from(*b)).sum();
            h[148..156].copy_from_slice(format!("{:06o}\0 ", sum).as_bytes());
            bytes.extend_from_slice(&h);
            let payload = vec![b'a'; *size as usize];
            bytes.extend(payload.iter());
            bytes.resize(bytes.len() + ((BLOCK - payload.len() % BLOCK) % BLOCK), 0);
        }
        bytes.resize(bytes.len() + BLOCK * 2, 0);
        bytes
    }

    #[test]
    fn detects_traversal_links_duplicates_truncation_and_checksum() {
        let report = inspect(
            Cursor::new(archive(&[
                ("../escape", 0, b'0', ""),
                ("link", 0, b'2', "../../escape"),
                ("same", 0, b'0', ""),
                ("same", 0, b'0', ""),
            ])),
            &Limits::default(),
        )
        .unwrap();
        assert!(!report.valid);
        assert_eq!(report.extraction_plan.len(), 2);
        assert!(report.findings.iter().any(|f| f.code == "unsafe_path"));
        assert!(report.findings.iter().any(|f| f.code == "unsafe_link"));
        assert!(report.findings.iter().any(|f| f.code == "duplicate_path"));
        let mut truncated = archive(&[("ok", 2, b'0', "")]);
        truncated.truncate(513);
        assert!(inspect(Cursor::new(truncated), &Limits::default()).is_err());
        let mut bad = archive(&[("ok", 0, b'0', "")]);
        bad[0] ^= 1;
        let report = inspect(Cursor::new(bad), &Limits::default()).unwrap();
        assert!(report
            .findings
            .iter()
            .any(|f| f.code == "checksum_mismatch"));
    }

    #[test]
    fn enforces_entry_and_expansion_limits() {
        let mut limits = Limits {
            max_entries: 1,
            ..Limits::default()
        };
        let report = inspect(
            Cursor::new(archive(&[("a", 0, b'0', ""), ("b", 0, b'0', "")])),
            &limits,
        )
        .unwrap();
        assert!(report.findings.iter().any(|f| f.code == "entry_limit"));
        limits = Limits {
            max_entries: 5,
            max_expanded_bytes: 1,
            ..Limits::default()
        };
        let report = inspect(Cursor::new(archive(&[("big", 2, b'0', "")])), &limits).unwrap();
        assert!(report.findings.iter().any(|f| f.code == "expanded_limit"));
        assert!(report.extraction_plan.is_empty());
    }
}
