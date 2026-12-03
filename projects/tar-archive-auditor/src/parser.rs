use crate::{Finding, Limits};
use std::collections::BTreeMap;
use std::io::{self, Read};

const BLOCK: usize = 512;
const IO_BUFFER: usize = 8192;

#[derive(Clone, Debug)]
pub(crate) struct ParsedEntry {
    pub index: u64,
    pub path: String,
    pub path_is_utf8: bool,
    pub kind: String,
    pub size: u64,
    pub link_target: Option<String>,
    pub link_is_utf8: bool,
}

pub(crate) struct ParsedArchive {
    pub entries: Vec<ParsedEntry>,
    pub findings: Vec<Finding>,
    pub archive_bytes: u64,
    pub complete: bool,
}

enum ReadStatus {
    Complete,
    Eof,
    Limit,
    InvalidPadding,
}

// The block has a fixed 512-byte size; keep it inline so scanning a long
// archive does not allocate once per header or zero-padding block.
#[allow(clippy::large_enum_variant)]
enum BlockStatus {
    Block([u8; BLOCK]),
    Eof,
    Partial,
    Limit,
}

struct Stream<R> {
    reader: R,
    bytes_read: u64,
    max_bytes: u64,
}

impl<R: Read> Stream<R> {
    fn new(reader: R, max_bytes: u64) -> Self {
        Self {
            reader,
            bytes_read: 0,
            max_bytes,
        }
    }

    fn read_some(&mut self, buffer: &mut [u8]) -> io::Result<Option<usize>> {
        let remaining = self.max_bytes.saturating_sub(self.bytes_read);
        if remaining == 0 {
            return Ok(None);
        }
        let amount = buffer
            .len()
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let count = self.reader.read(&mut buffer[..amount])?;
        self.bytes_read = self
            .bytes_read
            .checked_add(count as u64)
            .ok_or_else(|| io::Error::other("archive byte counter overflow"))?;
        Ok(Some(count))
    }

    fn read_block(&mut self) -> io::Result<BlockStatus> {
        let mut block = [0; BLOCK];
        let mut offset = 0;
        while offset < BLOCK {
            match self.read_some(&mut block[offset..])? {
                None => return Ok(BlockStatus::Limit),
                Some(0) if offset == 0 => return Ok(BlockStatus::Eof),
                Some(0) => return Ok(BlockStatus::Partial),
                Some(count) => offset += count,
            }
        }
        Ok(BlockStatus::Block(block))
    }

    fn read_exact_status(&mut self, buffer: &mut [u8]) -> io::Result<ReadStatus> {
        let mut offset = 0;
        while offset < buffer.len() {
            match self.read_some(&mut buffer[offset..])? {
                None => return Ok(ReadStatus::Limit),
                Some(0) => return Ok(ReadStatus::Eof),
                Some(count) => offset += count,
            }
        }
        Ok(ReadStatus::Complete)
    }

    fn read_vec(&mut self, size: u64) -> io::Result<Result<Vec<u8>, ReadStatus>> {
        let Ok(size) = usize::try_from(size) else {
            return Ok(Err(ReadStatus::Limit));
        };
        let mut data = Vec::new();
        if data.try_reserve_exact(size).is_err() {
            return Ok(Err(ReadStatus::Limit));
        }
        data.resize(size, 0);
        match self.read_exact_status(&mut data)? {
            ReadStatus::Complete => Ok(Ok(data)),
            status => Ok(Err(status)),
        }
    }

    fn consume(&mut self, size: u64, check_padding: bool) -> io::Result<Result<(), ReadStatus>> {
        let mut remaining = size;
        let mut buffer = [0u8; IO_BUFFER];
        while remaining > 0 {
            let amount = remaining.min(buffer.len() as u64) as usize;
            match self.read_exact_status(&mut buffer[..amount])? {
                ReadStatus::Complete => remaining -= amount as u64,
                status => return Ok(Err(status)),
            }
        }
        let padding = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
        if padding == 0 {
            return Ok(Ok(()));
        }
        let mut pad = [0u8; BLOCK - 1];
        match self.read_exact_status(&mut pad[..padding as usize])? {
            ReadStatus::Complete => {
                if check_padding && pad[..padding as usize].iter().any(|byte| *byte != 0) {
                    return Ok(Err(ReadStatus::InvalidPadding));
                }
                Ok(Ok(()))
            }
            status => Ok(Err(status)),
        }
    }
}

pub(crate) fn parse<R: Read>(reader: R, limits: &Limits) -> io::Result<ParsedArchive> {
    let mut stream = Stream::new(reader, limits.max_archive_bytes);
    let mut entries = Vec::new();
    let mut findings = Vec::new();
    let mut global_pax = BTreeMap::<String, String>::new();
    let mut local_pax = BTreeMap::<String, String>::new();
    let mut long_name: Option<(String, bool)> = None;
    let mut long_link: Option<(String, bool)> = None;
    let mut metadata_bytes = 0u64;
    let mut expanded_bytes = 0u64;
    let mut header_count = 0u64;
    let max_headers = limits.max_entries.saturating_mul(8).saturating_add(1024);
    let mut complete = false;

    'archive: loop {
        let header = match stream.read_block()? {
            BlockStatus::Block(block) => block,
            BlockStatus::Eof => {
                issue(
                    &mut findings,
                    "missing_end_marker",
                    None,
                    None,
                    "archive ended before the required two zero blocks",
                );
                break;
            }
            BlockStatus::Partial => {
                issue(
                    &mut findings,
                    "truncated_header",
                    None,
                    None,
                    "archive ended in the middle of a 512-byte header block",
                );
                break;
            }
            BlockStatus::Limit => {
                issue(
                    &mut findings,
                    "archive_limit",
                    None,
                    None,
                    "archive byte limit exceeded",
                );
                break;
            }
        };

        if header.iter().all(|byte| *byte == 0) {
            match stream.read_block()? {
                BlockStatus::Block(block) if block.iter().all(|byte| *byte == 0) => {}
                BlockStatus::Block(_) => {
                    issue(
                        &mut findings,
                        "invalid_end_marker",
                        None,
                        None,
                        "the first zero block is not followed by a second zero block",
                    );
                    break;
                }
                BlockStatus::Eof | BlockStatus::Partial => {
                    issue(
                        &mut findings,
                        "truncated_end_marker",
                        None,
                        None,
                        "archive ended before the second zero end block",
                    );
                    break;
                }
                BlockStatus::Limit => {
                    issue(
                        &mut findings,
                        "archive_limit",
                        None,
                        None,
                        "archive byte limit exceeded while reading end markers",
                    );
                    break;
                }
            }
            if !local_pax.is_empty() || long_name.is_some() || long_link.is_some() {
                issue(
                    &mut findings,
                    "dangling_extension",
                    None,
                    None,
                    "local extension metadata has no following archive entry",
                );
            }
            complete = true;
            loop {
                match stream.read_block()? {
                    BlockStatus::Block(block) if block.iter().all(|byte| *byte == 0) => {}
                    BlockStatus::Block(_) | BlockStatus::Partial => {
                        issue(
                            &mut findings,
                            "trailing_data",
                            None,
                            None,
                            "nonzero or partial data follows the TAR end markers",
                        );
                        complete = false;
                        break 'archive;
                    }
                    BlockStatus::Eof => break 'archive,
                    BlockStatus::Limit => {
                        issue(
                            &mut findings,
                            "archive_limit",
                            None,
                            None,
                            "archive byte limit exceeded while checking trailing padding",
                        );
                        complete = false;
                        break 'archive;
                    }
                }
            }
        }

        header_count = header_count.saturating_add(1);
        if header_count > max_headers {
            issue(
                &mut findings,
                "header_limit",
                None,
                None,
                "TAR header record count exceeds the safety bound derived from the entry limit",
            );
            break;
        }

        let stored_sum = match number(&header[148..156]) {
            Ok(value) => value,
            Err(message) => {
                issue(&mut findings, "invalid_checksum", None, None, message);
                break;
            }
        };
        let computed_sum: u64 = header
            .iter()
            .enumerate()
            .map(|(index, byte)| {
                if (148..156).contains(&index) {
                    32
                } else {
                    u64::from(*byte)
                }
            })
            .sum();
        if stored_sum != computed_sum {
            issue(
                &mut findings,
                "checksum_mismatch",
                None,
                None,
                format!("header checksum is {stored_sum}, expected {computed_sum}"),
            );
            break;
        }

        let magic = &header[257..263];
        let ustar = magic == b"ustar\0" || magic == b"ustar ";
        if !ustar && magic.iter().any(|byte| *byte != 0) {
            issue(
                &mut findings,
                "unsupported_format",
                None,
                None,
                "only V7 and POSIX ustar headers are supported",
            );
            break;
        }

        let (mut path, mut path_is_utf8) = decode_field(&header[0..100]);
        if ustar {
            let (prefix, prefix_is_utf8) = decode_field(&header[345..500]);
            if !prefix.is_empty() {
                path = format!("{prefix}/{path}");
            }
            path_is_utf8 &= prefix_is_utf8;
        }
        let (header_link, header_link_is_utf8) = decode_field(&header[157..257]);
        let kind_flag = header[156];
        let header_size = match number(&header[124..136]) {
            Ok(value) => value,
            Err(message) => {
                issue(&mut findings, "invalid_size", Some(&path), None, message);
                break;
            }
        };

        if matches!(kind_flag, b'x' | b'g' | b'L' | b'K') {
            metadata_bytes = match metadata_bytes.checked_add(header_size) {
                Some(value) => value,
                None => {
                    issue(
                        &mut findings,
                        "metadata_limit",
                        Some(&path),
                        None,
                        "metadata size overflow",
                    );
                    break;
                }
            };
            if metadata_bytes > limits.max_metadata_bytes {
                issue(
                    &mut findings,
                    "metadata_limit",
                    Some(&path),
                    None,
                    "metadata byte limit exceeded",
                );
                break;
            }
            let payload = match stream.read_vec(header_size)? {
                Ok(data) => data,
                Err(status) => {
                    record_read_failure(&mut findings, status, "extension metadata");
                    break;
                }
            };
            let padding = (BLOCK as u64 - header_size % BLOCK as u64) % BLOCK as u64;
            if padding > 0 {
                let mut pad = [0u8; BLOCK - 1];
                match stream.read_exact_status(&mut pad[..padding as usize])? {
                    ReadStatus::Complete if pad[..padding as usize].iter().all(|b| *b == 0) => {}
                    ReadStatus::Complete => {
                        issue(
                            &mut findings,
                            "invalid_padding",
                            Some(&path),
                            None,
                            "extension padding contains nonzero bytes",
                        );
                        break;
                    }
                    status => {
                        record_read_failure(&mut findings, status, "extension padding");
                        break;
                    }
                }
            }
            match kind_flag {
                b'x' | b'g' => match parse_pax(&payload) {
                    Ok(values) if kind_flag == b'x' => local_pax.extend(values),
                    Ok(values) => {
                        for (key, value) in values {
                            if value.is_empty() {
                                global_pax.remove(&key);
                            } else {
                                global_pax.insert(key, value);
                            }
                        }
                    }
                    Err(message) => {
                        issue(&mut findings, "malformed_pax", Some(&path), None, message);
                        break;
                    }
                },
                b'L' | b'K' => {
                    let content = payload.strip_suffix(&[0]).unwrap_or(&payload);
                    let content = content.strip_suffix(b"\n").unwrap_or(content);
                    match String::from_utf8(content.to_vec()) {
                        Ok(value) if kind_flag == b'L' => long_name = Some((value, true)),
                        Ok(value) => long_link = Some((value, true)),
                        Err(_) => {
                            issue(
                                &mut findings,
                                "invalid_extension_encoding",
                                Some(&path),
                                None,
                                "GNU long-name metadata is not UTF-8",
                            );
                            break;
                        }
                    }
                }
                _ => unreachable!(),
            }
            continue;
        }

        if entries.len() as u64 >= limits.max_entries {
            issue(
                &mut findings,
                "entry_limit",
                Some(&path),
                Some(entries.len() as u64 + 1),
                "archive entry count exceeds the configured limit",
            );
            break;
        }

        if kind_flag == b'S' {
            issue(
                &mut findings,
                "unsupported_sparse",
                Some(&path),
                None,
                "GNU sparse TAR entries are unsupported",
            );
            break;
        }

        let mut pax = global_pax.clone();
        pax.extend(std::mem::take(&mut local_pax));
        let mut sparse = pax.keys().any(|key| {
            key.starts_with("GNU.sparse")
                || key == "SCHILY.realsize"
                || key == "SCHILY.filetype" && pax.get(key).is_some_and(|v| v == "sparse")
        });
        if sparse {
            issue(
                &mut findings,
                "unsupported_sparse",
                Some(&path),
                Some(entries.len() as u64 + 1),
                "sparse file metadata is unsupported",
            );
            break;
        }

        if let Some((name, utf8)) = long_name.take() {
            path = name;
            path_is_utf8 = utf8;
        }
        if let Some(value) = pax.remove("path") {
            path = value;
            path_is_utf8 = true;
        }
        let mut link = header_link;
        let mut link_is_utf8 = header_link_is_utf8;
        if let Some((value, utf8)) = long_link.take() {
            link = value;
            link_is_utf8 = utf8;
        }
        if let Some(value) = pax.remove("linkpath") {
            link = value;
            link_is_utf8 = true;
        }
        let size = match pax.remove("size") {
            Some(value) => match parse_decimal(&value) {
                Ok(size) => size,
                Err(message) => {
                    issue(
                        &mut findings,
                        "invalid_pax_size",
                        Some(&path),
                        Some(entries.len() as u64 + 1),
                        message,
                    );
                    break;
                }
            },
            None => header_size,
        };

        for key in pax.keys() {
            if key.starts_with("GNU.sparse")
                || key == "SCHILY.realsize"
                || key == "SCHILY.filetype" && pax.get(key).is_some_and(|v| v == "sparse")
            {
                sparse = true;
            } else if !supported_pax_key(key) {
                issue(
                    &mut findings,
                    "unsupported_pax_key",
                    Some(&path),
                    Some(entries.len() as u64 + 1),
                    format!("PAX key {key:?} is not supported"),
                );
            }
        }
        if sparse {
            issue(
                &mut findings,
                "unsupported_sparse",
                Some(&path),
                Some(entries.len() as u64 + 1),
                "sparse file metadata is unsupported",
            );
            break;
        }

        let kind = match kind_flag {
            b'0' | 0 => "file",
            b'1' => "hardlink",
            b'2' => "symlink",
            b'5' => "directory",
            _ => "unsupported",
        }
        .to_owned();
        let next_expanded = expanded_bytes.saturating_add(size);
        if next_expanded > limits.max_expanded_bytes {
            issue(
                &mut findings,
                "expanded_limit",
                Some(&path),
                Some(entries.len() as u64 + 1),
                "expanded payload byte limit exceeded",
            );
            break;
        }
        expanded_bytes = next_expanded;
        let index = entries.len() as u64 + 1;
        entries.push(ParsedEntry {
            index,
            path,
            path_is_utf8,
            kind,
            size,
            link_target: matches!(kind_flag, b'1' | b'2').then_some(link),
            link_is_utf8,
        });
        if let Err(status) = stream.consume(size, true)? {
            record_read_failure(&mut findings, status, "entry payload or padding");
            break;
        }
    }

    Ok(ParsedArchive {
        entries,
        findings,
        archive_bytes: stream.bytes_read,
        complete,
    })
}

fn issue(
    findings: &mut Vec<Finding>,
    code: &str,
    path: Option<&str>,
    entry_index: Option<u64>,
    message: impl Into<String>,
) {
    findings.push(Finding {
        code: code.to_owned(),
        path: path.map(str::to_owned),
        entry_index,
        message: message.into(),
    });
}

fn record_read_failure(findings: &mut Vec<Finding>, status: ReadStatus, context: &str) {
    match status {
        ReadStatus::Complete => {}
        ReadStatus::InvalidPadding => issue(
            findings,
            "invalid_padding",
            None,
            None,
            format!("nonzero TAR padding follows {context}"),
        ),
        ReadStatus::Eof => issue(
            findings,
            "truncated_archive",
            None,
            None,
            format!("archive ended while reading {context}"),
        ),
        ReadStatus::Limit => issue(
            findings,
            "archive_limit",
            None,
            None,
            format!("archive byte limit exceeded while reading {context}"),
        ),
    }
}

fn number(bytes: &[u8]) -> Result<u64, String> {
    if bytes.first().is_some_and(|byte| byte & 0x80 != 0) {
        if bytes[0] & 0x40 != 0 {
            return Err("negative base-256 numeric field is unsupported".into());
        }
        let mut value = u64::from(bytes[0] & 0x7f);
        for byte in &bytes[1..] {
            value = value
                .checked_mul(256)
                .and_then(|number| number.checked_add(u64::from(*byte)))
                .ok_or_else(|| "base-256 numeric field overflows u64".to_owned())?;
        }
        return Ok(value);
    }
    let text = bytes
        .iter()
        .copied()
        .skip_while(|byte| *byte == b' ' || *byte == 0)
        .take_while(|byte| *byte != b' ' && *byte != 0)
        .collect::<Vec<_>>();
    if text.is_empty() {
        return Ok(0);
    }
    let text = std::str::from_utf8(&text).map_err(|_| "numeric field is not ASCII".to_owned())?;
    if !text.bytes().all(|byte| (b'0'..=b'7').contains(&byte)) {
        return Err("numeric field is not valid octal".into());
    }
    u64::from_str_radix(text, 8).map_err(|_| "octal numeric field overflows u64".to_owned())
}

fn decode_field(bytes: &[u8]) -> (String, bool) {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    let terminated_cleanly = bytes[end..].iter().all(|byte| *byte == 0);
    match std::str::from_utf8(&bytes[..end]) {
        Ok(value) => (value.trim_end_matches(' ').to_owned(), terminated_cleanly),
        Err(_) => (String::from_utf8_lossy(&bytes[..end]).into_owned(), false),
    }
}

fn parse_decimal(value: &str) -> Result<u64, String> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("PAX size must be an unsigned decimal integer".into());
    }
    value
        .parse::<u64>()
        .map_err(|_| "PAX size overflows u64".into())
}

fn parse_pax(data: &[u8]) -> Result<BTreeMap<String, String>, String> {
    let mut values = BTreeMap::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let space = data[offset..]
            .iter()
            .position(|byte| *byte == b' ')
            .map(|relative| offset + relative)
            .ok_or_else(|| "PAX record has no length separator".to_owned())?;
        let length_text = std::str::from_utf8(&data[offset..space])
            .map_err(|_| "PAX record length is not ASCII".to_owned())?;
        if length_text.is_empty() || !length_text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("PAX record length is not a positive decimal integer".into());
        }
        let length = length_text
            .parse::<usize>()
            .map_err(|_| "PAX record length overflows usize".to_owned())?;
        let end = offset
            .checked_add(length)
            .filter(|end| *end <= data.len() && *end > space + 1)
            .ok_or_else(|| "PAX record length exceeds extension payload".to_owned())?;
        let record = data[space + 1..end]
            .strip_suffix(b"\n")
            .ok_or_else(|| "PAX record is missing its newline terminator".to_owned())?;
        let equals = record
            .iter()
            .position(|byte| *byte == b'=')
            .ok_or_else(|| "PAX record is missing '='".to_owned())?;
        if equals == 0 {
            return Err("PAX key must not be empty".into());
        }
        let key = std::str::from_utf8(&record[..equals])
            .map_err(|_| "PAX key is not UTF-8".to_owned())?;
        let value = std::str::from_utf8(&record[equals + 1..])
            .map_err(|_| format!("PAX value for {key:?} is not UTF-8"))?;
        if key.contains('\0') || value.contains('\0') {
            return Err("PAX record contains a NUL byte".into());
        }
        values.insert(key.to_owned(), value.to_owned());
        offset = end;
    }
    Ok(values)
}

fn supported_pax_key(key: &str) -> bool {
    matches!(
        key,
        "path"
            | "linkpath"
            | "size"
            | "uid"
            | "gid"
            | "uname"
            | "gname"
            | "mtime"
            | "atime"
            | "ctime"
            | "comment"
            | "charset"
            | "hdrcharset"
            | "LIBARCHIVE.creationtime"
    )
}
