use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;
const MAX_SECTIONS: usize = 65_536;
const MAX_SYMBOLS: usize = 1_000_000;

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
    let format = object
        .get("format")
        .and_then(json::Value::string)
        .unwrap_or("json")
        .to_owned();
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
        exports.push(Export {
            name,
            visibility: item
                .get("visibility")
                .and_then(json::Value::string)
                .unwrap_or("default")
                .to_owned(),
            binding: optional_string(item.get("binding"))?,
            symbol_type: optional_string(item.get("symbol_type"))?,
            calling_convention: optional_string(item.get("calling_convention"))?,
            version: optional_string(item.get("version"))?,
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
    }
    impl Parser<'_> {
        fn space(&mut self) {
            while self
                .bytes
                .get(self.pos)
                .is_some_and(u8::is_ascii_whitespace)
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
fn checked_range(data: &[u8], offset: u64, size: u64) -> Option<&[u8]> {
    let start = usize::try_from(offset).ok()?;
    let len = usize::try_from(size).ok()?;
    data.get(start..start.checked_add(len)?)
}
fn cstr(bytes: &[u8], offset: usize) -> Option<String> {
    let rest = bytes.get(offset..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    std::str::from_utf8(&rest[..end]).ok().map(str::to_owned)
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
    let is64 = class == 2;
    let header_size = if is64 { 64 } else { 52 };
    if data.len() < header_size {
        return Err(AuditError("truncated ELF header".into()));
    }
    let u16at = |offset: usize| endian.u16(&data[offset..offset + 2]);
    let machine = u16at(18);
    let (section_offset, entry_size, count) = if is64 {
        (endian.u64(&data[40..48]), u16at(58), u16at(60) as usize)
    } else {
        (
            u64::from(endian.u32(&data[32..36])),
            u16at(46),
            u16at(48) as usize,
        )
    };
    let min_section_size = if is64 { 64 } else { 40 };
    if count > MAX_SECTIONS || (count > 0 && usize::from(entry_size) < min_section_size) {
        return Err(AuditError("invalid or excessive ELF section table".into()));
    }
    let table_size = u64::from(entry_size)
        .checked_mul(count as u64)
        .ok_or_else(|| AuditError("ELF section table size overflow".into()))?;
    let table = checked_range(data, section_offset, table_size)
        .ok_or_else(|| AuditError("ELF section table exceeds file bounds".into()))?;
    let mut sections = Vec::with_capacity(count);
    for chunk in table.chunks_exact(usize::from(entry_size)) {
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
    let mut exports = Vec::new();
    for (table_index, symbols) in sections
        .iter()
        .enumerate()
        .filter(|(_, section)| section.kind == 11)
    {
        let min_entry_size = if is64 { 24 } else { 16 };
        if symbols.entsize < min_entry_size
            || symbols.entsize == 0
            || symbols.size % symbols.entsize != 0
            || symbols.size / symbols.entsize > MAX_SYMBOLS as u64
        {
            return Err(AuditError(format!(
                "invalid or excessive dynamic symbol table at section {table_index}"
            )));
        }
        let entries = checked_range(data, symbols.offset, symbols.size)
            .ok_or_else(|| AuditError("dynamic symbol table exceeds file bounds".into()))?;
        let names_section = sections.get(symbols.link as usize).ok_or_else(|| {
            AuditError("dynamic symbol table has invalid string-table link".into())
        })?;
        let names = checked_range(data, names_section.offset, names_section.size)
            .ok_or_else(|| AuditError("dynamic symbol string table exceeds file bounds".into()))?;
        for entry in entries.chunks_exact(symbols.entsize as usize) {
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
                version: None,
                size: Some(size),
            });
        }
    }
    exports.sort_by(|left, right| left.name.cmp(&right.name));
    exports.dedup_by(|left, right| left == right);
    Ok(Inventory {
        format: if is64 { "ELF64" } else { "ELF32" }.into(),
        architecture: Some(architecture(machine).into()),
        exports,
    })
}
fn architecture(machine: u16) -> &'static str {
    match machine {
        3 => "x86",
        40 => "arm",
        62 => "x86_64",
        183 => "aarch64",
        243 => "riscv",
        _ => "unknown",
    }
}

pub fn compare(baseline: &Inventory, candidate: &Inventory) -> Comparison {
    let before: BTreeMap<&str, &Export> = baseline
        .exports
        .iter()
        .map(|item| (item.name.as_str(), item))
        .collect();
    let after: BTreeMap<&str, &Export> = candidate
        .exports
        .iter()
        .map(|item| (item.name.as_str(), item))
        .collect();
    let names: BTreeSet<&str> = before.keys().chain(after.keys()).copied().collect();
    let mut changes = Vec::new();
    for name in names {
        match (before.get(name), after.get(name)) {
            (Some(old), None) => changes.push(Change {
                kind: "removed".into(),
                severity: "breaking".into(),
                symbol: name.into(),
                evidence: "exported symbol is absent from candidate".into(),
                before: Some((*old).clone()),
                after: None,
            }),
            (None, Some(new)) => changes.push(Change {
                kind: "added".into(),
                severity: "info".into(),
                symbol: name.into(),
                evidence: "new exported symbol".into(),
                before: None,
                after: Some((*new).clone()),
            }),
            (Some(old), Some(new)) if old != new => {
                let mut evidence = Vec::new();
                if old.visibility != new.visibility {
                    evidence.push(format!(
                        "visibility changed from {} to {}",
                        old.visibility, new.visibility
                    ));
                }
                if old.binding != new.binding {
                    evidence.push("symbol binding changed".into());
                }
                if old.symbol_type != new.symbol_type {
                    evidence.push("symbol type changed".into());
                }
                if old.calling_convention != new.calling_convention {
                    evidence.push("calling convention changed".into());
                }
                if old.version != new.version {
                    evidence.push("symbol version changed".into());
                }
                if old.size != new.size {
                    evidence.push(format!(
                        "symbol size changed from {:?} to {:?}",
                        old.size, new.size
                    ));
                }
                let severity = if evidence.is_empty() { "low" } else { "high" };
                changes.push(Change {
                    kind: "changed".into(),
                    severity: severity.into(),
                    symbol: name.into(),
                    evidence: evidence.join("; "),
                    before: Some((*old).clone()),
                    after: Some((*new).clone()),
                });
            }
            _ => {}
        }
    }
    let compatible = changes
        .iter()
        .all(|item| item.severity != "breaking" && item.severity != "high");
    Comparison {
        compatible,
        changes,
    }
}

pub fn inventory_json(inventory: &Inventory) -> String {
    let exports = inventory.exports.iter().map(|item| format!("{{\"name\":{},\"visibility\":{},\"binding\":{},\"symbol_type\":{},\"calling_convention\":{},\"version\":{},\"size\":{}}}", json::string(&item.name), json::string(&item.visibility), opt_string(item.binding.as_deref()), opt_string(item.symbol_type.as_deref()), opt_string(item.calling_convention.as_deref()), opt_string(item.version.as_deref()), item.size.map_or_else(|| "null".into(), |size| size.to_string()))).collect::<Vec<_>>().join(",\n    ");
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
fn export_json(value: Option<&Export>) -> String {
    value.map_or_else(
        || "null".into(),
        |item| {
            inventory_json(&Inventory {
                format: "".into(),
                architecture: None,
                exports: vec![item.clone()],
            })
            .split("\"exports\": [\n    ")
            .nth(1)
            .unwrap()
            .split("\n  ]")
            .next()
            .unwrap()
            .to_owned()
        },
    )
}
pub fn comparison_json(report: &Comparison) -> String {
    let changes = report.changes.iter().map(|item| format!("{{\"kind\":{},\"severity\":{},\"symbol\":{},\"evidence\":{},\"before\":{},\"after\":{}}}", json::string(&item.kind), json::string(&item.severity), json::string(&item.symbol), json::string(&item.evidence), export_json(item.before.as_ref()), export_json(item.after.as_ref()))).collect::<Vec<_>>().join(",\n    ");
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
            br#"{"unused":-1.25e+3,"exports":[{"name":"api","calling_convention":"C"}]}"#,
        )
        .unwrap();
        assert_eq!(parsed.exports[0].calling_convention.as_deref(), Some("C"));
        let encoded = inventory_json(&parsed);
        assert_eq!(inventory(encoded.as_bytes()).unwrap(), parsed);
    }
}
