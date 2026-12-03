use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;
const MAX_SECTIONS: usize = 65_536;
const MAX_SYMBOLS: usize = 1_000_000;
const MAX_JSON_VALUES: usize = MAX_SYMBOLS * 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    pub format: String,
    pub architecture: Option<String>,
    pub exports: Vec<Export>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub visibility: String,
    pub binding: Option<String>,
    pub symbol_type: Option<String>,
    pub calling_convention: Option<String>,
    pub version: Option<String>,
    pub version_default: Option<bool>,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub kind: String,
    pub severity: String,
    pub symbol: String,
    pub evidence: String,
    pub before: Option<Export>,
    pub after: Option<Export>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    pub compatible: bool,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditError(pub String);

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AuditError {}

pub fn inventory(data: &[u8]) -> Result<Inventory, AuditError> {
    if data.len() > MAX_INPUT_BYTES {
        return Err(AuditError(format!(
            "input exceeds {MAX_INPUT_BYTES} byte limit"
        )));
    }
    if data.starts_with(b"\x7fELF") {
        return parse_elf(data);
    }
    let parsed = json::parse(data).map_err(AuditError)?;
    inventory_from_json(parsed)
}

pub fn inventory_from_json(value: json::Value) -> Result<Inventory, AuditError> {
    let object = value
        .object()
        .ok_or_else(|| AuditError("inventory JSON must be an object".into()))?;
    let format = match object.get("format") {
        None => "json".to_owned(),
        Some(json::Value::String(value)) => value.clone(),
        Some(_) => return Err(AuditError("inventory format must be a string".into())),
    };
    let architecture = optional_string(object.get("architecture"))?;
    let entries = object
        .get("exports")
        .and_then(json::Value::array)
        .ok_or_else(|| AuditError("inventory exports must be an array".into()))?;
    if entries.len() > MAX_SYMBOLS {
        return Err(AuditError("inventory exceeds symbol limit".into()));
    }
    let mut exports = Vec::with_capacity(entries.len());
    for entry in entries {
        let item = entry
            .object()
            .ok_or_else(|| AuditError("each export must be an object".into()))?;
        let name = item
            .get("name")
            .and_then(json::Value::string)
            .ok_or_else(|| AuditError("export name must be a string".into()))?
            .to_owned();
        if name.is_empty() {
            return Err(AuditError("export name must not be empty".into()));
        }
        if name.contains('\0') {
            return Err(AuditError("export name must not contain a NUL byte".into()));
        }
        let visibility = match item.get("visibility") {
            None => "default".to_owned(),
            Some(json::Value::String(value)) => value.clone(),
            Some(_) => return Err(AuditError("export visibility must be a string".into())),
        };
        let version = optional_string(item.get("version"))?;
        let version_default = match item.get("version_default") {
            None | Some(json::Value::Null) => None,
            Some(json::Value::Bool(value)) => Some(*value),
            _ => {
                return Err(AuditError(
                    "version_default must be a boolean or null".into(),
                ))
            }
        };
        if version.is_none() && version_default.is_some() {
            return Err(AuditError(
                "version_default requires a symbol version".into(),
            ));
        }
        exports.push(Export {
            name,
            visibility,
            binding: optional_string(item.get("binding"))?,
            symbol_type: optional_string(item.get("symbol_type"))?,
            calling_convention: optional_string(item.get("calling_convention"))?,
            version,
            version_default,
            size: match item.get("size") {
                None | Some(json::Value::Null) => None,
                Some(json::Value::Number(text)) => {
                    Some(text.parse().map_err(|_| {
                        AuditError("export size must be a nonnegative integer".into())
                    })?)
                }
                _ => {
                    return Err(AuditError(
                        "export size must be a nonnegative integer or null".into(),
                    ))
                }
            },
        });
    }
    let mut identities = BTreeSet::new();
    if exports
        .iter()
        .any(|export| !identities.insert((export.name.as_str(), export.version.as_deref())))
    {
        return Err(AuditError(
            "inventory contains duplicate symbol names with the same version".into(),
        ));
    }
    exports.sort_by(|left, right| {
        (&left.name, &left.version, left.version_default).cmp(&(
            &right.name,
            &right.version,
            right.version_default,
        ))
    });
    Ok(Inventory {
        format,
        architecture,
        exports,
    })
}

fn optional_string(value: Option<&json::Value>) -> Result<Option<String>, AuditError> {
    match value {
        None | Some(json::Value::Null) => Ok(None),
        Some(json::Value::String(text)) => Ok(Some(text.clone())),
        _ => Err(AuditError(
            "optional metadata fields must be strings or null".into(),
        )),
    }
}

pub mod json {
    use std::collections::BTreeMap;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Value {
        Null,
        Bool(bool),
        Number(String),
        String(String),
        Array(Vec<Value>),
        Object(BTreeMap<String, Value>),
    }
    impl Value {
        pub fn object(&self) -> Option<&BTreeMap<String, Value>> {
            if let Self::Object(v) = self {
                Some(v)
            } else {
                None
            }
        }
        pub fn array(&self) -> Option<&Vec<Value>> {
            if let Self::Array(v) = self {
                Some(v)
            } else {
                None
            }
        }
        pub fn string(&self) -> Option<&str> {
            if let Self::String(v) = self {
                Some(v)
            } else {
                None
            }
        }
    }

    pub fn parse(input: &[u8]) -> Result<Value, String> {
        let text = std::str::from_utf8(input).map_err(|_| "JSON is not UTF-8".to_owned())?;
        let mut parser = Parser {
            bytes: text.as_bytes(),
            pos: 0,
            values: 0,
        };
        let value = parser.value(0)?;
        parser.space();
        if parser.pos != parser.bytes.len() {
            return Err("trailing bytes after JSON value".into());
        }
        Ok(value)
    }

    struct Parser<'a> {
        bytes: &'a [u8],
        pos: usize,
        values: usize,
    }
    impl Parser<'_> {
        fn space(&mut self) {
            while self
                .bytes
                .get(self.pos)
                .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
            {
                self.pos += 1;
            }
        }
        fn take(&mut self) -> Result<u8, String> {
            let byte = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| "unexpected end of JSON".to_owned())?;
            self.pos += 1;
            Ok(byte)
        }
        fn value(&mut self, depth: usize) -> Result<Value, String> {
            if depth > 64 {
                return Err("JSON nesting exceeds 64 levels".into());
            }
            self.values += 1;
            if self.values > super::MAX_JSON_VALUES {
                return Err("JSON value count exceeds limit".into());
            }
            self.space();
            match self.bytes.get(self.pos).copied() {
                Some(b'n') => {
                    self.literal(b"null")?;
                    Ok(Value::Null)
                }
                Some(b't') => {
                    self.literal(b"true")?;
                    Ok(Value::Bool(true))
                }
                Some(b'f') => {
                    self.literal(b"false")?;
                    Ok(Value::Bool(false))
                }
                Some(b'"') => self.string().map(Value::String),
                Some(b'[') => self.array(depth + 1),
                Some(b'{') => self.object(depth + 1),
                Some(b'-' | b'0'..=b'9') => self.number().map(Value::Number),
                _ => Err(format!("invalid JSON value at byte {}", self.pos)),
            }
        }
        fn literal(&mut self, expected: &[u8]) -> Result<(), String> {
            if self.bytes.get(self.pos..self.pos + expected.len()) == Some(expected) {
                self.pos += expected.len();
                Ok(())
            } else {
                Err(format!("invalid JSON literal at byte {}", self.pos))
            }
        }
        fn string(&mut self) -> Result<String, String> {
            self.take()?;
            let mut output = String::new();
            loop {
                match self.take()? {
                    b'"' => return Ok(output),
                    b'\\' => match self.take()? {
                        b'"' => output.push('"'),
                        b'\\' => output.push('\\'),
                        b'/' => output.push('/'),
                        b'b' => output.push('\u{0008}'),
                        b'f' => output.push('\u{000c}'),
                        b'n' => output.push('\n'),
                        b'r' => output.push('\r'),
                        b't' => output.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            if (0xd800..=0xdbff).contains(&first) {
                                if self.take()? != b'\\' || self.take()? != b'u' {
                                    return Err("invalid JSON surrogate pair".into());
                                }
                                let second = self.hex4()?;
                                if !(0xdc00..=0xdfff).contains(&second) {
                                    return Err("invalid JSON surrogate pair".into());
                                }
                                let scalar = 0x10000
                                    + ((u32::from(first) - 0xd800) << 10)
                                    + (u32::from(second) - 0xdc00);
                                output.push(
                                    char::from_u32(scalar)
                                        .ok_or_else(|| "invalid Unicode scalar".to_owned())?,
                                );
                            } else if (0xdc00..=0xdfff).contains(&first) {
                                return Err("unpaired JSON low surrogate".into());
                            } else {
                                output.push(
                                    char::from_u32(u32::from(first))
                                        .ok_or_else(|| "invalid Unicode scalar".to_owned())?,
                                );
                            }
                        }
                        _ => return Err("invalid JSON string escape".into()),
                    },
                    byte if byte < 0x20 => return Err("control byte in JSON string".into()),
                    byte if byte.is_ascii() => output.push(char::from(byte)),
                    byte => {
                        self.pos -= 1;
                        let start = self.pos;
                        let tail = std::str::from_utf8(&self.bytes[start..])
                            .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                        let ch = tail
                            .chars()
                            .next()
                            .ok_or_else(|| "truncated UTF-8".to_owned())?;
                        output.push(ch);
                        self.pos += ch.len_utf8();
                        let _ = byte;
                    }
                }
            }
        }
        fn hex4(&mut self) -> Result<u16, String> {
            let bytes = self
                .bytes
                .get(self.pos..self.pos + 4)
                .ok_or_else(|| "truncated JSON Unicode escape".to_owned())?;
            let mut result = 0u16;
            for byte in bytes {
                result = result
                    .checked_mul(16)
                    .ok_or_else(|| "invalid JSON Unicode escape".to_owned())?
                    + u16::from(
                        (*byte as char)
                            .to_digit(16)
                            .ok_or_else(|| "invalid JSON Unicode escape".to_owned())?
                            as u8,
                    );
            }
            self.pos += 4;
            Ok(result)
        }
        fn number(&mut self) -> Result<String, String> {
            let start = self.pos;
            if self.bytes.get(self.pos) == Some(&b'-') {
                self.pos += 1;
            }
            if self.bytes.get(self.pos) == Some(&b'0') {
                self.pos += 1;
            } else {
                let digits = self.pos;
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
                if digits == self.pos {
                    return Err("invalid JSON number".into());
                }
            }
            if self.bytes.get(self.pos) == Some(&b'.') {
                self.pos += 1;
                let digits = self.pos;
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
                if digits == self.pos {
                    return Err("invalid JSON fraction".into());
                }
            }
            if self
                .bytes
                .get(self.pos)
                .is_some_and(|byte| matches!(byte, b'e' | b'E'))
            {
                self.pos += 1;
                if self
                    .bytes
                    .get(self.pos)
                    .is_some_and(|byte| matches!(byte, b'+' | b'-'))
                {
                    self.pos += 1;
                }
                let digits = self.pos;
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
                if digits == self.pos {
                    return Err("invalid JSON exponent".into());
                }
            }
            std::str::from_utf8(&self.bytes[start..self.pos])
                .map(str::to_owned)
                .map_err(|_| "invalid JSON number".to_owned())
        }
        fn array(&mut self, depth: usize) -> Result<Value, String> {
            self.take()?;
            self.space();
            let mut items = Vec::new();
            if self.bytes.get(self.pos) == Some(&b']') {
                self.pos += 1;
                return Ok(Value::Array(items));
            }
            loop {
                items.push(self.value(depth)?);
                self.space();
                match self.take()? {
                    b']' => return Ok(Value::Array(items)),
                    b',' => {}
                    _ => return Err("expected comma or closing bracket".into()),
                }
            }
        }
        fn object(&mut self, depth: usize) -> Result<Value, String> {
            self.take()?;
            self.space();
            let mut items = BTreeMap::new();
            if self.bytes.get(self.pos) == Some(&b'}') {
                self.pos += 1;
                return Ok(Value::Object(items));
            }
            loop {
                self.space();
                if self.bytes.get(self.pos) != Some(&b'"') {
                    return Err("expected object key string".into());
                }
                let key = self.string()?;
                self.space();
                if self.take()? != b':' {
                    return Err("expected colon after object key".into());
                }
                let value = self.value(depth)?;
                if items.insert(key, value).is_some() {
                    return Err("duplicate JSON object key".into());
                }
                self.space();
                match self.take()? {
                    b'}' => return Ok(Value::Object(items)),
                    b',' => {}
                    _ => return Err("expected comma or closing brace".into()),
                }
            }
        }
    }

    pub fn string(value: &str) -> String {
        let mut output = String::from("\"");
        for ch in value.chars() {
            match ch {
                '"' => output.push_str("\\\""),
                '\\' => output.push_str("\\\\"),
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '\t' => output.push_str("\\t"),
                ch if ch < ' ' => output.push_str(&format!("\\u{:04x}", ch as u32)),
                ch => output.push(ch),
            }
        }
        output.push('"');
        output
    }
}

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}
impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        match self {
            Self::Little => u16::from_le_bytes(a),
            Self::Big => u16::from_be_bytes(a),
        }
    }
    fn u32(self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        match self {
            Self::Little => u32::from_le_bytes(a),
            Self::Big => u32::from_be_bytes(a),
        }
    }
    fn u64(self, b: &[u8]) -> u64 {
        let a = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
        match self {
            Self::Little => u64::from_le_bytes(a),
            Self::Big => u64::from_be_bytes(a),
        }
    }
}
#[derive(Clone, Copy)]
struct Section {
    kind: u32,
    offset: u64,
    size: u64,
    link: u32,
    entsize: u64,
}
#[derive(Clone, Copy)]
struct LoadSegment {
    offset: u64,
    address: u64,
    file_size: u64,
}
fn checked_range(data: &[u8], offset: u64, size: u64) -> Option<&[u8]> {
    let start = usize::try_from(offset).ok()?;
    let len = usize::try_from(size).ok()?;
    data.get(start..start.checked_add(len)?)
}
fn mapped_tail<'a>(data: &'a [u8], segments: &[LoadSegment], address: u64) -> Option<&'a [u8]> {
    let mut best = None;
    for segment in segments {
        let Some(delta) = address.checked_sub(segment.address) else {
            continue;
        };
        let Some(remaining) = segment.file_size.checked_sub(delta) else {
            continue;
        };
        let Some(file_offset) = segment.offset.checked_add(delta) else {
            continue;
        };
        if best.is_none_or(|(_, best_remaining)| remaining > best_remaining) {
            best = Some((file_offset, remaining));
        }
    }
    let (offset, remaining) = best?;
    checked_range(data, offset, remaining)
}
fn mapped_range<'a>(
    data: &'a [u8],
    segments: &[LoadSegment],
    address: u64,
    size: u64,
) -> Option<&'a [u8]> {
    segments.iter().find_map(|segment| {
        let delta = address.checked_sub(segment.address)?;
        if delta.checked_add(size)? > segment.file_size {
            return None;
        }
        checked_range(data, segment.offset.checked_add(delta)?, size)
    })
}
fn cstr(bytes: &[u8], offset: usize) -> Option<String> {
    let rest = bytes.get(offset..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    std::str::from_utf8(&rest[..end]).ok().map(str::to_owned)
}

fn elf_version_definitions(
    data: &[u8],
    endian: Endian,
    sections: &[Section],
) -> Result<BTreeMap<(usize, u16), String>, AuditError> {
    let mut definitions = BTreeMap::new();
    for section in sections
        .iter()
        .filter(|section| section.kind == 0x6fff_fffd)
    {
        let strings_section = sections.get(section.link as usize).ok_or_else(|| {
            AuditError("ELF version definitions have an invalid string-table link".into())
        })?;
        let strings = checked_range(data, strings_section.offset, strings_section.size)
            .ok_or_else(|| AuditError("ELF version string table exceeds file bounds".into()))?;
        let records = checked_range(data, section.offset, section.size)
            .ok_or_else(|| AuditError("ELF version definitions exceed file bounds".into()))?;
        let mut offset = 0usize;
        while offset < records.len() {
            if definitions.len() >= MAX_SECTIONS {
                return Err(AuditError(
                    "ELF version definition count exceeds limit".into(),
                ));
            }
            let header = records
                .get(offset..offset + 20)
                .ok_or_else(|| AuditError("truncated ELF version definition".into()))?;
            let version = endian.u16(&header[0..2]);
            let index = endian.u16(&header[4..6]) & 0x7fff;
            let count = endian.u16(&header[6..8]);
            let auxiliary_offset = usize::try_from(endian.u32(&header[12..16]))
                .map_err(|_| AuditError("ELF version auxiliary offset overflow".into()))?;
            if version != 1 || count == 0 {
                return Err(AuditError("invalid ELF version definition".into()));
            }
            let auxiliary_start = offset
                .checked_add(auxiliary_offset)
                .ok_or_else(|| AuditError("ELF version auxiliary offset overflow".into()))?;
            let auxiliary = records
                .get(auxiliary_start..auxiliary_start.saturating_add(8))
                .ok_or_else(|| AuditError("truncated ELF version auxiliary record".into()))?;
            let name_offset = endian.u32(&auxiliary[0..4]) as usize;
            let name = cstr(strings, name_offset)
                .ok_or_else(|| AuditError("invalid ELF version name".into()))?;
            if name.is_empty() {
                return Err(AuditError("empty ELF version name".into()));
            }
            if definitions
                .insert((section.link as usize, index), name)
                .is_some()
            {
                return Err(AuditError("duplicate ELF version definition index".into()));
            }
            let next = endian.u32(&header[16..20]) as usize;
            if next == 0 {
                break;
            }
            let next_offset = offset
                .checked_add(next)
                .ok_or_else(|| AuditError("ELF version definition offset overflow".into()))?;
            if next_offset <= offset {
                return Err(AuditError("invalid ELF version definition chain".into()));
            }
            offset = next_offset;
        }
    }
    Ok(definitions)
}

fn parse_dynamic_symbols(
    endian: Endian,
    is64: bool,
    entries: &[u8],
    entry_size: usize,
    names: &[u8],
    version_symbols: Option<&[u8]>,
    version_definitions: &BTreeMap<u16, String>,
) -> Result<Vec<Export>, AuditError> {
    let mut exports = Vec::new();
    for (symbol_index, entry) in entries.chunks_exact(entry_size).enumerate() {
        let (name_offset, info, other, section_index, size) = if is64 {
            (
                endian.u32(&entry[0..4]),
                entry[4],
                entry[5],
                endian.u16(&entry[6..8]),
                endian.u64(&entry[16..24]),
            )
        } else {
            (
                endian.u32(&entry[0..4]),
                entry[12],
                entry[13],
                endian.u16(&entry[14..16]),
                u64::from(endian.u32(&entry[8..12])),
            )
        };
        let binding = info >> 4;
        let symbol_type = info & 15;
        let visibility = other & 3;
        if name_offset == 0
            || section_index == 0
            || !matches!(binding, 1 | 2 | 10)
            || !matches!(visibility, 0 | 3)
        {
            continue;
        }
        let name = cstr(names, name_offset as usize).ok_or_else(|| {
            AuditError("invalid UTF-8 or unterminated dynamic symbol name".into())
        })?;
        if name.is_empty() {
            continue;
        }
        let (version, version_default) = if let Some(version_symbols) = version_symbols {
            let offset = symbol_index * 2;
            let version = endian.u16(&version_symbols[offset..offset + 2]);
            let version_index = version & 0x7fff;
            if version_index > 1 {
                let version_name = version_definitions
                    .get(&version_index)
                    .ok_or_else(|| {
                        AuditError(format!(
                            "unresolved ELF version index {version_index} for symbol {name}"
                        ))
                    })?
                    .clone();
                (Some(version_name), Some(version & 0x8000 == 0))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        exports.push(Export {
            name,
            visibility: if visibility == 0 {
                "default"
            } else {
                "protected"
            }
            .into(),
            binding: Some(
                match binding {
                    1 => "global",
                    2 => "weak",
                    _ => "gnu_unique",
                }
                .into(),
            ),
            symbol_type: Some(
                match symbol_type {
                    0 => "notype",
                    1 => "object",
                    2 => "function",
                    3 => "section",
                    4 => "file",
                    5 => "common",
                    6 => "tls",
                    10 => "ifunc",
                    _ => "unknown",
                }
                .into(),
            ),
            calling_convention: None,
            version,
            version_default,
            size: Some(size),
        });
    }
    Ok(exports)
}

fn normalize_elf_exports(mut exports: Vec<Export>) -> Result<Vec<Export>, AuditError> {
    exports.sort_by(|left, right| {
        (&left.name, &left.version, left.version_default).cmp(&(
            &right.name,
            &right.version,
            right.version_default,
        ))
    });
    exports.dedup_by(|left, right| left == right);
    if exports
        .windows(2)
        .any(|pair| pair[0].name == pair[1].name && pair[0].version == pair[1].version)
    {
        return Err(AuditError(
            "ELF contains duplicate exported symbols with the same version".into(),
        ));
    }
    Ok(exports)
}

fn parse_elf(data: &[u8]) -> Result<Inventory, AuditError> {
    if data.len() < 16 {
        return Err(AuditError("truncated ELF identification".into()));
    }
    let class = data[4];
    let endian = match data[5] {
        1 => Endian::Little,
        2 => Endian::Big,
        _ => return Err(AuditError("unsupported ELF byte order".into())),
    };
    if !matches!(class, 1 | 2) {
        return Err(AuditError("unsupported ELF class".into()));
    }
    if data[6] != 1 {
        return Err(AuditError("unsupported ELF identification version".into()));
    }
    let is64 = class == 2;
    let header_size = if is64 { 64 } else { 52 };
    if data.len() < header_size {
        return Err(AuditError("truncated ELF header".into()));
    }
    let u16at = |offset: usize| endian.u16(&data[offset..offset + 2]);
    if endian.u32(&data[20..24]) != 1 {
        return Err(AuditError("unsupported ELF header version".into()));
    }
    let machine = u16at(18);
    let (program_offset, program_entry_size, program_count) = if is64 {
        (endian.u64(&data[32..40]), u16at(54), u16at(56))
    } else {
        (u64::from(endian.u32(&data[28..32])), u16at(42), u16at(44))
    };
    let (section_offset, entry_size, raw_count) = if is64 {
        (endian.u64(&data[40..48]), u16at(58), u16at(60))
    } else {
        (u64::from(endian.u32(&data[32..36])), u16at(46), u16at(48))
    };
    let min_section_size = if is64 { 64 } else { 40 };
    if (raw_count > 0 || section_offset > 0) && usize::from(entry_size) < min_section_size {
        return Err(AuditError("invalid or excessive ELF section table".into()));
    }
    let count = if raw_count == 0 && section_offset > 0 {
        let first = checked_range(data, section_offset, u64::from(entry_size))
            .ok_or_else(|| AuditError("ELF section table exceeds file bounds".into()))?;
        let extended_count = if is64 {
            endian.u64(&first[32..40])
        } else {
            u64::from(endian.u32(&first[20..24]))
        };
        usize::try_from(extended_count)
            .map_err(|_| AuditError("ELF section count exceeds host limits".into()))?
    } else {
        usize::from(raw_count)
    };
    if count > MAX_SECTIONS {
        return Err(AuditError("invalid or excessive ELF section table".into()));
    }
    let table_size = u64::from(entry_size)
        .checked_mul(count as u64)
        .ok_or_else(|| AuditError("ELF section table size overflow".into()))?;
    let table = checked_range(data, section_offset, table_size)
        .ok_or_else(|| AuditError("ELF section table exceeds file bounds".into()))?;
    let mut sections = Vec::with_capacity(count);
    let section_entry_size = usize::from(entry_size).max(1);
    for chunk in table.chunks_exact(section_entry_size).take(count) {
        let (kind, offset, size, link, entsize) = if is64 {
            (
                endian.u32(&chunk[4..8]),
                endian.u64(&chunk[24..32]),
                endian.u64(&chunk[32..40]),
                endian.u32(&chunk[40..44]),
                endian.u64(&chunk[56..64]),
            )
        } else {
            (
                endian.u32(&chunk[4..8]),
                u64::from(endian.u32(&chunk[16..20])),
                u64::from(endian.u32(&chunk[20..24])),
                endian.u32(&chunk[24..28]),
                u64::from(endian.u32(&chunk[36..40])),
            )
        };
        sections.push(Section {
            kind,
            offset,
            size,
            link,
            entsize,
        });
    }
    if !sections.iter().any(|section| section.kind == 11) {
        return parse_dynamic_inventory(
            data,
            endian,
            is64,
            machine,
            program_offset,
            program_entry_size,
            program_count,
        );
    }
    let version_definitions = elf_version_definitions(data, endian, &sections)?;
    let mut exports = Vec::new();
    let mut symbol_count = 0usize;
    for (table_index, symbols) in sections
        .iter()
        .enumerate()
        .filter(|(_, section)| section.kind == 11)
    {
        let min_entry_size = if is64 { 24 } else { 16 };
        if symbols.entsize < min_entry_size || symbols.size % symbols.entsize != 0 {
            return Err(AuditError(format!(
                "invalid or excessive dynamic symbol table at section {table_index}"
            )));
        }
        let entry_size = usize::try_from(symbols.entsize).map_err(|_| {
            AuditError(format!(
                "dynamic symbol entry size exceeds host limits at section {table_index}"
            ))
        })?;
        let table_symbol_count = usize::try_from(symbols.size / symbols.entsize).map_err(|_| {
            AuditError(format!(
                "dynamic symbol count exceeds host limits at section {table_index}"
            ))
        })?;
        symbol_count = symbol_count
            .checked_add(table_symbol_count)
            .ok_or_else(|| AuditError("dynamic symbol count overflow".into()))?;
        if symbol_count > MAX_SYMBOLS {
            return Err(AuditError("ELF exceeds dynamic symbol limit".into()));
        }
        let entries = checked_range(data, symbols.offset, symbols.size)
            .ok_or_else(|| AuditError("dynamic symbol table exceeds file bounds".into()))?;
        let names_section = sections.get(symbols.link as usize).ok_or_else(|| {
            AuditError("dynamic symbol table has invalid string-table link".into())
        })?;
        let names = checked_range(data, names_section.offset, names_section.size)
            .ok_or_else(|| AuditError("dynamic symbol string table exceeds file bounds".into()))?;
        let mut version_sections = sections
            .iter()
            .filter(|section| section.kind == 0x6fff_ffff && section.link as usize == table_index);
        let version_section = version_sections.next();
        if version_sections.next().is_some() {
            return Err(AuditError(
                "dynamic symbol table has multiple ELF version-symbol sections".into(),
            ));
        }
        let version_symbols = if let Some(section) = version_section {
            let expected_size = (table_symbol_count as u64)
                .checked_mul(2)
                .ok_or_else(|| AuditError("ELF version-symbol table size overflow".into()))?;
            if section.size != expected_size {
                return Err(AuditError(
                    "ELF version-symbol table does not match dynamic symbol count".into(),
                ));
            }
            Some(
                checked_range(data, section.offset, section.size).ok_or_else(|| {
                    AuditError("ELF version-symbol table exceeds file bounds".into())
                })?,
            )
        } else {
            None
        };
        let table_versions: BTreeMap<u16, String> = version_definitions
            .iter()
            .filter(|(key, _)| key.0 == symbols.link as usize)
            .map(|((_, index), name)| (*index, name.clone()))
            .collect();
        exports.extend(parse_dynamic_symbols(
            endian,
            is64,
            entries,
            entry_size,
            names,
            version_symbols,
            &table_versions,
        )?);
    }
    let exports = normalize_elf_exports(exports)?;
    Ok(Inventory {
        format: if is64 { "ELF64" } else { "ELF32" }.into(),
        architecture: Some(architecture(
            machine,
            is64,
            matches!(endian, Endian::Little),
        )),
        exports,
    })
}
fn architecture(machine: u16, is64: bool, little_endian: bool) -> String {
    let suffix = if little_endian { "" } else { "-be" };
    match (machine, is64) {
        (3, false) if little_endian => "x86".into(),
        (40, false) => format!("arm{suffix}"),
        (62, true) if little_endian => "x86_64".into(),
        (183, true) => format!("aarch64{suffix}"),
        (243, true) => format!("riscv64{suffix}"),
        (243, false) => format!("riscv32{suffix}"),
        _ => format!(
            "elf-machine-{machine}-{}-{}",
            if is64 { 64 } else { 32 },
            if little_endian { "le" } else { "be" }
        ),
    }
}

fn parse_dynamic_inventory(
    data: &[u8],
    endian: Endian,
    is64: bool,
    machine: u16,
    program_offset: u64,
    program_entry_size: u16,
    raw_program_count: u16,
) -> Result<Inventory, AuditError> {
    let empty_inventory = || Inventory {
        format: if is64 { "ELF64" } else { "ELF32" }.into(),
        architecture: Some(architecture(
            machine,
            is64,
            matches!(endian, Endian::Little),
        )),
        exports: Vec::new(),
    };
    let program_count = usize::from(raw_program_count);
    if program_count == 0 {
        return Ok(empty_inventory());
    }
    if raw_program_count == u16::MAX || program_count > MAX_SECTIONS {
        return Err(AuditError(
            "invalid or excessive ELF program header table".into(),
        ));
    }
    let min_program_size = if is64 { 56 } else { 32 };
    if usize::from(program_entry_size) < min_program_size || program_offset == 0 {
        return Err(AuditError("invalid ELF program header table".into()));
    }
    let table_size = u64::from(program_entry_size)
        .checked_mul(program_count as u64)
        .ok_or_else(|| AuditError("ELF program header table size overflow".into()))?;
    let table = checked_range(data, program_offset, table_size)
        .ok_or_else(|| AuditError("ELF program header table exceeds file bounds".into()))?;
    let mut load_segments = Vec::new();
    let mut dynamic_segment = None;
    for entry in table.chunks_exact(usize::from(program_entry_size)) {
        let kind = endian.u32(&entry[0..4]);
        let (offset, address, file_size) = if is64 {
            (
                endian.u64(&entry[8..16]),
                endian.u64(&entry[16..24]),
                endian.u64(&entry[32..40]),
            )
        } else {
            (
                u64::from(endian.u32(&entry[4..8])),
                u64::from(endian.u32(&entry[8..12])),
                u64::from(endian.u32(&entry[16..20])),
            )
        };
        match kind {
            1 => load_segments.push(LoadSegment {
                offset,
                address,
                file_size,
            }),
            2 if dynamic_segment.is_some() => {
                return Err(AuditError("ELF has multiple dynamic segments".into()));
            }
            2 => dynamic_segment = Some((offset, file_size)),
            _ => {}
        }
    }
    let Some((dynamic_offset, dynamic_size)) = dynamic_segment else {
        return Ok(empty_inventory());
    };
    let dynamic = checked_range(data, dynamic_offset, dynamic_size)
        .ok_or_else(|| AuditError("ELF dynamic segment exceeds file bounds".into()))?;
    let dynamic_entry_size = if is64 { 16 } else { 8 };
    if dynamic.len() % dynamic_entry_size != 0 {
        return Err(AuditError("invalid ELF dynamic segment size".into()));
    }
    let mut tags = BTreeMap::new();
    let mut terminated = false;
    for entry in dynamic.chunks_exact(dynamic_entry_size) {
        let (tag, value) = if is64 {
            (endian.u64(&entry[0..8]), endian.u64(&entry[8..16]))
        } else {
            (
                u64::from(endian.u32(&entry[0..4])),
                u64::from(endian.u32(&entry[4..8])),
            )
        };
        if tag == 0 {
            terminated = true;
            break;
        }
        if matches!(
            tag,
            4 | 5 | 6 | 10 | 11 | 0x6fff_fef5 | 0x6fff_fff0 | 0x6fff_fffc | 0x6fff_fffd
        ) && tags
            .insert(tag, value)
            .is_some_and(|previous| previous != value)
        {
            return Err(AuditError(format!("conflicting ELF dynamic tag {tag:#x}")));
        }
    }
    if !terminated {
        return Err(AuditError("ELF dynamic segment has no terminator".into()));
    }

    let get_tag = |tag: u64, label: &str| {
        tags.get(&tag)
            .copied()
            .ok_or_else(|| AuditError(format!("ELF dynamic segment is missing {label}")))
    };
    let symbol_count = dynamic_symbol_count(data, endian, is64, &load_segments, &tags)?;
    if symbol_count == 0 {
        return Err(AuditError("ELF dynamic symbol table is empty".into()));
    }
    if symbol_count > MAX_SYMBOLS {
        return Err(AuditError("ELF exceeds dynamic symbol limit".into()));
    }
    let string_table_address = get_tag(5, "DT_STRTAB")?;
    let string_table_size = get_tag(10, "DT_STRSZ")?;
    let string_table = mapped_range(
        data,
        &load_segments,
        string_table_address,
        string_table_size,
    )
    .ok_or_else(|| AuditError("ELF dynamic string table exceeds file bounds".into()))?;
    let symbol_table_address = get_tag(6, "DT_SYMTAB")?;
    let symbol_entry_size = get_tag(11, "DT_SYMENT")?;
    let min_symbol_size = if is64 { 24 } else { 16 };
    if symbol_entry_size < min_symbol_size {
        return Err(AuditError("invalid ELF dynamic symbol entry size".into()));
    }
    let symbol_table_size = symbol_entry_size
        .checked_mul(symbol_count as u64)
        .ok_or_else(|| AuditError("ELF dynamic symbol table size overflow".into()))?;
    let symbol_table = mapped_range(
        data,
        &load_segments,
        symbol_table_address,
        symbol_table_size,
    )
    .ok_or_else(|| AuditError("ELF dynamic symbol table exceeds file bounds".into()))?;
    let symbol_entry_size = usize::try_from(symbol_entry_size)
        .map_err(|_| AuditError("ELF dynamic symbol entry size exceeds host limits".into()))?;

    let version_definitions =
        dynamic_version_definitions(data, endian, &load_segments, string_table, &tags)?;
    let version_symbols = if let Some(address) = tags.get(&0x6fff_fff0) {
        let size = (symbol_count as u64)
            .checked_mul(2)
            .ok_or_else(|| AuditError("ELF version-symbol table size overflow".into()))?;
        Some(
            mapped_range(data, &load_segments, *address, size)
                .ok_or_else(|| AuditError("ELF version-symbol table exceeds file bounds".into()))?,
        )
    } else {
        None
    };
    let exports = parse_dynamic_symbols(
        endian,
        is64,
        symbol_table,
        symbol_entry_size,
        string_table,
        version_symbols,
        &version_definitions,
    )?;
    Ok(Inventory {
        format: if is64 { "ELF64" } else { "ELF32" }.into(),
        architecture: Some(architecture(
            machine,
            is64,
            matches!(endian, Endian::Little),
        )),
        exports: normalize_elf_exports(exports)?,
    })
}

fn dynamic_symbol_count(
    data: &[u8],
    endian: Endian,
    is64: bool,
    load_segments: &[LoadSegment],
    tags: &BTreeMap<u64, u64>,
) -> Result<usize, AuditError> {
    let sysv = tags
        .get(&4)
        .map(|address| sysv_hash_symbol_count(data, endian, load_segments, *address))
        .transpose()?;
    let gnu = tags
        .get(&0x6fff_fef5)
        .map(|address| gnu_hash_symbol_count(data, endian, is64, load_segments, *address))
        .transpose()?;
    match (sysv, gnu) {
        (Some(sysv), Some(gnu)) if sysv != gnu => Err(AuditError(
            "ELF hash tables disagree on dynamic symbol count".into(),
        )),
        (Some(count), _) | (_, Some(count)) => Ok(count),
        (None, None) => Err(AuditError(
            "ELF dynamic segment has no supported symbol hash table".into(),
        )),
    }
}

fn sysv_hash_symbol_count(
    data: &[u8],
    endian: Endian,
    load_segments: &[LoadSegment],
    address: u64,
) -> Result<usize, AuditError> {
    let header = mapped_range(data, load_segments, address, 8)
        .ok_or_else(|| AuditError("ELF SysV hash table header exceeds file bounds".into()))?;
    let bucket_count = u64::from(endian.u32(&header[0..4]));
    let symbol_count = u64::from(endian.u32(&header[4..8]));
    if symbol_count > MAX_SYMBOLS as u64 || bucket_count > MAX_SYMBOLS as u64 {
        return Err(AuditError(
            "ELF SysV hash table exceeds symbol limits".into(),
        ));
    }
    let word_count = bucket_count
        .checked_add(symbol_count)
        .ok_or_else(|| AuditError("ELF SysV hash table size overflow".into()))?;
    let table_size = 8u64
        .checked_add(
            word_count
                .checked_mul(4)
                .ok_or_else(|| AuditError("ELF SysV hash table size overflow".into()))?,
        )
        .ok_or_else(|| AuditError("ELF SysV hash table size overflow".into()))?;
    mapped_range(data, load_segments, address, table_size)
        .ok_or_else(|| AuditError("ELF SysV hash table exceeds file bounds".into()))?;
    usize::try_from(symbol_count)
        .map_err(|_| AuditError("ELF dynamic symbol count exceeds host limits".into()))
}

fn gnu_hash_symbol_count(
    data: &[u8],
    endian: Endian,
    is64: bool,
    load_segments: &[LoadSegment],
    address: u64,
) -> Result<usize, AuditError> {
    let header = mapped_range(data, load_segments, address, 16)
        .ok_or_else(|| AuditError("ELF GNU hash table header exceeds file bounds".into()))?;
    let bucket_count = endian.u32(&header[0..4]) as usize;
    let symbol_offset = endian.u32(&header[4..8]) as usize;
    let bloom_count = endian.u32(&header[8..12]) as usize;
    if bucket_count > MAX_SYMBOLS || bloom_count > MAX_SYMBOLS || symbol_offset > MAX_SYMBOLS {
        return Err(AuditError(
            "ELF GNU hash table exceeds symbol limits".into(),
        ));
    }
    let bloom_size = (bloom_count as u64)
        .checked_mul(if is64 { 8 } else { 4 })
        .ok_or_else(|| AuditError("ELF GNU hash bloom size overflow".into()))?;
    let bloom_address = address
        .checked_add(16)
        .ok_or_else(|| AuditError("ELF GNU hash bloom address overflow".into()))?;
    mapped_range(data, load_segments, bloom_address, bloom_size)
        .ok_or_else(|| AuditError("ELF GNU hash bloom filter exceeds file bounds".into()))?;
    let buckets_address = bloom_address
        .checked_add(bloom_size)
        .ok_or_else(|| AuditError("ELF GNU hash bucket address overflow".into()))?;
    let bucket_bytes = (bucket_count as u64)
        .checked_mul(4)
        .ok_or_else(|| AuditError("ELF GNU hash bucket size overflow".into()))?;
    let buckets = mapped_range(data, load_segments, buckets_address, bucket_bytes)
        .ok_or_else(|| AuditError("ELF GNU hash buckets exceed file bounds".into()))?;
    let chains_address = buckets_address
        .checked_add(bucket_bytes)
        .ok_or_else(|| AuditError("ELF GNU hash chain address overflow".into()))?;
    let chain_bytes = mapped_tail(data, load_segments, chains_address)
        .ok_or_else(|| AuditError("ELF GNU hash chains exceed file bounds".into()))?;
    let (chain_words, _) = chain_bytes.as_chunks::<4>();
    let chains: Vec<u32> = chain_words
        .iter()
        .take(MAX_SYMBOLS)
        .map(|word| endian.u32(word))
        .collect();
    let symbol_offset = u32::try_from(symbol_offset)
        .map_err(|_| AuditError("ELF GNU hash symbol offset exceeds limits".into()))?;
    let mut symbol_count = symbol_offset as usize;
    let (bucket_words, _) = buckets.as_chunks::<4>();
    for bucket in bucket_words {
        let mut symbol_index = endian.u32(bucket);
        if symbol_index == 0 {
            continue;
        }
        if symbol_index < symbol_offset {
            return Err(AuditError("invalid ELF GNU hash bucket".into()));
        }
        loop {
            if symbol_index as usize >= MAX_SYMBOLS {
                return Err(AuditError("ELF GNU hash exceeds symbol limit".into()));
            }
            let chain_index = (symbol_index - symbol_offset) as usize;
            let chain = *chains
                .get(chain_index)
                .ok_or_else(|| AuditError("truncated ELF GNU hash chain".into()))?;
            if chain & 1 != 0 {
                symbol_count = symbol_count.max(symbol_index as usize + 1);
                break;
            }
            symbol_index = symbol_index
                .checked_add(1)
                .ok_or_else(|| AuditError("ELF GNU hash chain index overflow".into()))?;
        }
    }
    Ok(symbol_count)
}

fn dynamic_version_definitions(
    data: &[u8],
    endian: Endian,
    load_segments: &[LoadSegment],
    strings: &[u8],
    tags: &BTreeMap<u64, u64>,
) -> Result<BTreeMap<u16, String>, AuditError> {
    let address = tags.get(&0x6fff_fffc);
    let count = tags.get(&0x6fff_fffd);
    let (Some(address), Some(count)) = (address, count) else {
        if address.is_some() || count.is_some() {
            return Err(AuditError(
                "incomplete ELF version definition metadata".into(),
            ));
        }
        return Ok(BTreeMap::new());
    };
    let count = usize::try_from(*count)
        .map_err(|_| AuditError("ELF version definition count exceeds host limits".into()))?;
    if count > MAX_SECTIONS {
        return Err(AuditError(
            "ELF version definition count exceeds limit".into(),
        ));
    }
    let mut definitions = BTreeMap::new();
    let mut record_address = *address;
    for record_index in 0..count {
        let header = mapped_range(data, load_segments, record_address, 20)
            .ok_or_else(|| AuditError("ELF version definition exceeds file bounds".into()))?;
        let version = endian.u16(&header[0..2]);
        let index = endian.u16(&header[4..6]) & 0x7fff;
        let auxiliary_count = endian.u16(&header[6..8]);
        let auxiliary_offset = u64::from(endian.u32(&header[12..16]));
        if version != 1 || auxiliary_count == 0 {
            return Err(AuditError("invalid ELF version definition".into()));
        }
        let auxiliary_address = record_address
            .checked_add(auxiliary_offset)
            .ok_or_else(|| AuditError("ELF version auxiliary address overflow".into()))?;
        let auxiliary = mapped_range(data, load_segments, auxiliary_address, 8)
            .ok_or_else(|| AuditError("ELF version auxiliary record exceeds file bounds".into()))?;
        let name_offset = endian.u32(&auxiliary[0..4]) as usize;
        let name = cstr(strings, name_offset)
            .ok_or_else(|| AuditError("invalid ELF version name".into()))?;
        if name.is_empty() || definitions.insert(index, name).is_some() {
            return Err(AuditError(
                "invalid or duplicate ELF version definition".into(),
            ));
        }
        if record_index + 1 < count {
            let next = u64::from(endian.u32(&header[16..20]));
            if next == 0 {
                return Err(AuditError("truncated ELF version definition chain".into()));
            }
            record_address = record_address
                .checked_add(next)
                .ok_or_else(|| AuditError("ELF version definition address overflow".into()))?;
        }
    }
    Ok(definitions)
}

pub fn compare(baseline: &Inventory, candidate: &Inventory) -> Comparison {
    let mut changes = Vec::new();
    if let (Some(before), Some(after)) = (&baseline.architecture, &candidate.architecture) {
        if before != after {
            changes.push(Change {
                kind: "changed".into(),
                severity: "breaking".into(),
                symbol: "(architecture)".into(),
                evidence: format!("architecture changed from {before} to {after}"),
                before: None,
                after: None,
            });
        }
    }

    let before = exports_by_name(&baseline.exports);
    let after = exports_by_name(&candidate.exports);
    let names: BTreeSet<&str> = before.keys().chain(after.keys()).copied().collect();
    for name in names {
        let old_versions = before.get(name);
        let new_versions = after.get(name);
        let versions: BTreeSet<Option<&str>> = old_versions
            .into_iter()
            .flat_map(|exports| exports.keys().copied())
            .chain(
                new_versions
                    .into_iter()
                    .flat_map(|exports| exports.keys().copied()),
            )
            .collect();
        let mut unmatched_before = Vec::new();
        let mut unmatched_after = Vec::new();
        for version in versions {
            match (
                old_versions.and_then(|exports| exports.get(&version)),
                new_versions.and_then(|exports| exports.get(&version)),
            ) {
                (Some(old), Some(new)) => {
                    if let Some(change) = compare_export(old, new) {
                        changes.push(change);
                    }
                }
                (Some(old), None) => unmatched_before.push(*old),
                (None, Some(new)) => unmatched_after.push(*new),
                (None, None) => {}
            }
        }
        if unmatched_before.len() == 1 && unmatched_after.len() == 1 {
            if let Some(change) = compare_export(unmatched_before[0], unmatched_after[0]) {
                changes.push(change);
            }
        } else {
            changes.extend(unmatched_before.into_iter().map(|old| Change {
                kind: "removed".into(),
                severity: "breaking".into(),
                symbol: name.into(),
                evidence: match (old.version.as_deref(), old.version_default) {
                    (Some(version), Some(true)) => {
                        format!("default symbol version {version} is absent from candidate")
                    }
                    (Some(version), Some(false)) => {
                        format!("non-default symbol version {version} is absent from candidate")
                    }
                    (Some(version), None) => {
                        format!("exported symbol version {version} is absent from candidate")
                    }
                    (None, _) => "exported symbol is absent from candidate".into(),
                },
                before: Some(old.clone()),
                after: None,
            }));
            changes.extend(unmatched_after.into_iter().map(|new| Change {
                kind: "added".into(),
                severity: "info".into(),
                symbol: name.into(),
                evidence: match (new.version.as_deref(), new.version_default) {
                    (Some(version), Some(true)) => {
                        format!("new default symbol version {version}")
                    }
                    (Some(version), Some(false)) => {
                        format!("new non-default symbol version {version}")
                    }
                    (Some(version), None) => format!("new exported symbol version {version}"),
                    (None, _) => "new exported symbol".into(),
                },
                before: None,
                after: Some(new.clone()),
            }));
        }
    }
    let compatible = changes.iter().all(|item| item.severity != "breaking");
    Comparison {
        compatible,
        changes,
    }
}

type ExportVersions<'a> = BTreeMap<Option<&'a str>, &'a Export>;
type ExportsByName<'a> = BTreeMap<&'a str, ExportVersions<'a>>;

fn exports_by_name(exports: &[Export]) -> ExportsByName<'_> {
    let mut result = BTreeMap::new();
    for export in exports {
        result
            .entry(export.name.as_str())
            .or_insert_with(BTreeMap::new)
            .insert(export.version.as_deref(), export);
    }
    result
}

fn compare_export(old: &Export, new: &Export) -> Option<Change> {
    let mut evidence = Vec::new();
    let mut breaking = false;
    if old.version != new.version {
        evidence.push(format!(
            "symbol version changed from {:?} to {:?}",
            old.version, new.version
        ));
        breaking = true;
    }
    if old.visibility != new.visibility {
        evidence.push(format!(
            "visibility changed from {} to {}",
            old.visibility, new.visibility
        ));
    }
    compare_known_metadata(
        "symbol binding",
        old.binding.as_deref(),
        new.binding.as_deref(),
        &mut evidence,
        &mut breaking,
    );
    compare_known_metadata(
        "symbol type",
        old.symbol_type.as_deref(),
        new.symbol_type.as_deref(),
        &mut evidence,
        &mut breaking,
    );
    compare_known_metadata(
        "calling convention",
        old.calling_convention.as_deref(),
        new.calling_convention.as_deref(),
        &mut evidence,
        &mut breaking,
    );
    if let (Some(before), Some(after)) = (old.version_default, new.version_default) {
        if before != after {
            evidence.push(format!(
                "default symbol version status changed from {before} to {after}"
            ));
            breaking = true;
        }
    }
    if let (Some(before), Some(after)) = (old.size, new.size) {
        if before != after {
            match (old.symbol_type.as_deref(), new.symbol_type.as_deref()) {
                (Some("function"), Some("function")) => {}
                (Some("object" | "tls" | "common"), _) | (_, Some("object" | "tls" | "common")) => {
                    evidence.push(format!("data symbol size changed from {before} to {after}"));
                    breaking = true;
                }
                _ => evidence.push(format!(
                    "symbol size changed from {before} to {after} with incomplete type metadata"
                )),
            }
        }
    }
    if evidence.is_empty() {
        return None;
    }
    Some(Change {
        kind: "changed".into(),
        severity: if breaking { "breaking" } else { "warning" }.into(),
        symbol: old.name.clone(),
        evidence: evidence.join("; "),
        before: Some(old.clone()),
        after: Some(new.clone()),
    })
}

fn compare_known_metadata(
    label: &str,
    before: Option<&str>,
    after: Option<&str>,
    evidence: &mut Vec<String>,
    breaking: &mut bool,
) {
    if let (Some(before), Some(after)) = (before, after) {
        if before != after {
            evidence.push(format!("{label} changed from {before} to {after}"));
            *breaking = true;
        }
    }
}

pub fn inventory_json(inventory: &Inventory) -> String {
    let exports = inventory
        .exports
        .iter()
        .map(export_json_value)
        .collect::<Vec<_>>()
        .join(",\n    ");
    format!(
        "{{\n  \"format\": {},\n  \"architecture\": {},\n  \"exports\": [\n    {}\n  ]\n}}\n",
        json::string(&inventory.format),
        opt_string(inventory.architecture.as_deref()),
        exports
    )
}
fn opt_string(value: Option<&str>) -> String {
    value.map_or_else(|| "null".into(), json::string)
}
fn opt_bool(value: Option<bool>) -> &'static str {
    match value {
        None => "null",
        Some(true) => "true",
        Some(false) => "false",
    }
}
fn export_json_value(item: &Export) -> String {
    format!(
        "{{\"name\":{},\"visibility\":{},\"binding\":{},\"symbol_type\":{},\"calling_convention\":{},\"version\":{},\"version_default\":{},\"size\":{}}}",
        json::string(&item.name),
        json::string(&item.visibility),
        opt_string(item.binding.as_deref()),
        opt_string(item.symbol_type.as_deref()),
        opt_string(item.calling_convention.as_deref()),
        opt_string(item.version.as_deref()),
        opt_bool(item.version_default),
        item.size.map_or_else(|| "null".into(), |size| size.to_string())
    )
}
fn export_json(value: Option<&Export>) -> String {
    value.map_or_else(|| "null".into(), export_json_value)
}
pub fn comparison_json(report: &Comparison) -> String {
    let changes = report
        .changes
        .iter()
        .map(|item| {
            format!(
                "{{\"kind\":{},\"severity\":{},\"symbol\":{},\"evidence\":{},\"before\":{},\"after\":{}}}",
                json::string(&item.kind),
                json::string(&item.severity),
                json::string(&item.symbol),
                json::string(&item.evidence),
                export_json(item.before.as_ref()),
                export_json(item.after.as_ref())
            )
        })
        .collect::<Vec<_>>()
        .join(",\n    ");
    format!(
        "{{\n  \"compatible\": {},\n  \"changes\": [\n    {}\n  ]\n}}",
        report.compatible, changes
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn export(name: &str) -> Export {
        Export {
            name: name.into(),
            visibility: "default".into(),
            binding: Some("global".into()),
            symbol_type: Some("function".into()),
            calling_convention: None,
            version: None,
            version_default: None,
            size: Some(8),
        }
    }
    #[test]
    fn comparison_reports_removal_and_preserves_unchanged_export() {
        let baseline = Inventory {
            format: "json".into(),
            architecture: None,
            exports: vec![export("removed"), export("stable")],
        };
        let candidate = Inventory {
            format: "json".into(),
            architecture: None,
            exports: vec![export("stable")],
        };
        let report = compare(&baseline, &candidate);
        assert!(!report.compatible);
        assert_eq!(report.changes.len(), 1);
        assert_eq!(report.changes[0].symbol, "removed");
        assert_eq!(report.changes[0].kind, "removed");
    }
    #[test]
    fn json_inventory_round_trips_abi_metadata() {
        let parsed = inventory(
            br#"{"unused":-1.25e+3,"exports":[{"name":"z"},{"name":"api","calling_convention":"C","version":"LIB_1","version_default":true},{"name":"api","version":"LIB_0"}]}"#,
        )
        .unwrap();
        assert_eq!(parsed.exports[0].name, "api");
        assert_eq!(parsed.exports[0].version.as_deref(), Some("LIB_0"));
        assert_eq!(parsed.exports[1].calling_convention.as_deref(), Some("C"));
        assert_eq!(parsed.exports[1].version_default, Some(true));
        assert_eq!(parsed.exports[2].name, "z");
        assert_eq!(parsed.exports[2].visibility, "default");
        let encoded = inventory_json(&parsed);
        assert_eq!(inventory(encoded.as_bytes()).unwrap(), parsed);
        assert!(encoded.contains("\"binding\":null"));
        assert!(encoded.contains("\"version_default\":null"));
    }

    #[test]
    fn json_rejects_nonstandard_whitespace() {
        assert!(json::parse(b"\x0bnull").is_err());
        assert!(json::parse(b"\x0cnull").is_err());
    }

    #[test]
    fn comparison_flags_abi_changes_without_treating_function_size_as_abi() {
        let mut function_before = export("function");
        function_before.symbol_type = Some("function".into());
        let mut function_after = function_before.clone();
        function_after.size = Some(32);

        let mut data_before = export("data");
        data_before.symbol_type = Some("object".into());
        data_before.size = Some(4);
        let mut data_after = data_before.clone();
        data_after.size = Some(8);

        let mut version_before = export("versioned");
        version_before.version = Some("LIB_1".into());
        let mut version_after = version_before.clone();
        version_after.version = Some("LIB_2".into());

        let mut default_before = export("default_version");
        default_before.version = Some("LIB_1".into());
        default_before.version_default = Some(true);
        let mut default_after = default_before.clone();
        default_after.version_default = Some(false);

        let baseline = Inventory {
            format: "ELF64".into(),
            architecture: Some("x86_64".into()),
            exports: vec![function_before, data_before, version_before, default_before],
        };
        let candidate = Inventory {
            format: "ELF64".into(),
            architecture: Some("aarch64".into()),
            exports: vec![function_after, data_after, version_after, default_after],
        };
        let report = compare(&baseline, &candidate);

        assert!(!report.compatible);
        assert_eq!(report.changes.len(), 4);
        assert!(report
            .changes
            .iter()
            .any(|change| change.symbol == "(architecture)"));
        assert!(report
            .changes
            .iter()
            .any(|change| { change.symbol == "data" && change.severity == "breaking" }));
        assert!(report.changes.iter().any(|change| {
            change.symbol == "versioned" && change.evidence.contains("version changed")
        }));
        assert!(report.changes.iter().any(|change| {
            change.symbol == "default_version"
                && change.evidence.contains("default symbol version status")
        }));
        assert!(!report
            .changes
            .iter()
            .any(|change| change.symbol == "function"));
    }

    #[test]
    fn duplicate_json_symbol_identity_is_rejected() {
        let result = inventory(
            br#"{"exports":[{"name":"api","version":"LIB_1","version_default":true},{"name":"api","version":"LIB_1","version_default":false}]}"#,
        );
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("duplicate symbol names"));
    }

    #[test]
    fn unknown_version_default_metadata_does_not_split_symbol_identity() {
        let mut before = export("api");
        before.version = Some("LIB_1".into());
        let mut after = before.clone();
        after.version_default = Some(true);
        let report = compare(
            &Inventory {
                format: "ELF64".into(),
                architecture: None,
                exports: vec![before],
            },
            &Inventory {
                format: "ELF64".into(),
                architecture: None,
                exports: vec![after],
            },
        );
        assert!(report.compatible);
        assert!(report.changes.is_empty());
    }
}
