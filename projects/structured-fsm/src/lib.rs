use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError(pub String);

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SchemaError {}

#[derive(Debug, Clone)]
enum Schema {
    Null,
    Bool,
    String(Option<Vec<String>>),
    Number {
        min: Option<f64>,
        max: Option<f64>,
        integer: bool,
    },
    Array {
        item: Box<Schema>,
        min: usize,
        max: Option<usize>,
    },
    Object {
        properties: BTreeMap<String, Schema>,
        required: BTreeSet<String>,
        additional: bool,
    },
    Enum(Vec<Value>),
}

fn compile(value: &Value, path: &str) -> Result<Schema, SchemaError> {
    let obj = value
        .as_object()
        .ok_or_else(|| SchemaError(format!("{path}: schema must be an object")))?;
    const SUPPORTED: &[&str] = &[
        "type",
        "properties",
        "required",
        "additionalProperties",
        "items",
        "minItems",
        "maxItems",
        "enum",
        "const",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
    ];
    for key in obj.keys() {
        if !SUPPORTED.contains(&key.as_str()) {
            return Err(SchemaError(format!("{path}: unsupported keyword '{key}'")));
        }
    }
    if let Some(v) = obj.get("enum") {
        let values = v
            .as_array()
            .ok_or_else(|| SchemaError(format!("{path}.enum must be an array")))?;
        if values.is_empty() {
            return Err(SchemaError(format!("{path}.enum must not be empty")));
        }
        return Ok(Schema::Enum(values.clone()));
    }
    if let Some(v) = obj.get("const") {
        return Ok(Schema::Enum(vec![v.clone()]));
    }
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| SchemaError(format!("{path}: 'type' is required and must be a string")))?;
    match kind {
        "null" => Ok(Schema::Null),
        "boolean" => Ok(Schema::Bool),
        "string" => {
            for key in ["minLength", "maxLength"] {
                if obj.contains_key(key) {
                    return Err(SchemaError(format!(
                        "{path}.{key}: length constraints are unsupported by the streaming engine"
                    )));
                }
            }
            Ok(Schema::String(None))
        }
        "number" | "integer" => {
            let min = number_bound(obj.get("minimum"), path, "minimum")?;
            let max = number_bound(obj.get("maximum"), path, "maximum")?;
            if min.zip(max).is_some_and(|(a, b)| a > b) {
                return Err(SchemaError(format!("{path}: minimum exceeds maximum")));
            }
            Ok(Schema::Number {
                min,
                max,
                integer: kind == "integer",
            })
        }
        "array" => {
            let item = compile(
                obj.get("items")
                    .ok_or_else(|| SchemaError(format!("{path}.items is required")))?,
                &format!("{path}.items"),
            )?;
            let min = usize_field(obj.get("minItems"), 0, path, "minItems")?;
            let max = optional_usize_field(obj.get("maxItems"), path, "maxItems")?;
            if max.is_some_and(|m| m < min) {
                return Err(SchemaError(format!(
                    "{path}: maxItems is less than minItems"
                )));
            }
            Ok(Schema::Array {
                item: Box::new(item),
                min,
                max,
            })
        }
        "object" => {
            let raw = obj
                .get("properties")
                .and_then(Value::as_object)
                .ok_or_else(|| SchemaError(format!("{path}.properties must be an object")))?;
            let mut properties = BTreeMap::new();
            for (name, schema) in raw {
                properties.insert(
                    name.clone(),
                    compile(schema, &format!("{path}.properties.{name}"))?,
                );
            }
            let required = obj
                .get("required")
                .map(|v| {
                    v.as_array()
                        .ok_or_else(|| SchemaError(format!("{path}.required must be an array")))
                        .and_then(|a| {
                            a.iter()
                                .map(|v| {
                                    v.as_str().map(str::to_owned).ok_or_else(|| {
                                        SchemaError(format!(
                                            "{path}.required entries must be strings"
                                        ))
                                    })
                                })
                                .collect::<Result<BTreeSet<_>, _>>()
                        })
                })
                .transpose()?
                .unwrap_or_default();
            for name in &required {
                if !properties.contains_key(name) {
                    return Err(SchemaError(format!(
                        "{path}.required references unknown property '{name}'"
                    )));
                }
            }
            let additional = match obj.get("additionalProperties") {
                None => false,
                Some(Value::Bool(v)) => *v,
                Some(_) => {
                    return Err(SchemaError(format!(
                        "{path}.additionalProperties schemas are unsupported"
                    )))
                }
            };
            Ok(Schema::Object {
                properties,
                required,
                additional,
            })
        }
        other => Err(SchemaError(format!("{path}: unsupported type '{other}'"))),
    }
}
fn number_bound(v: Option<&Value>, path: &str, name: &str) -> Result<Option<f64>, SchemaError> {
    v.map(|x| {
        x.as_f64()
            .ok_or_else(|| SchemaError(format!("{path}.{name} must be numeric")))
    })
    .transpose()
}
fn usize_field(
    v: Option<&Value>,
    default: usize,
    path: &str,
    name: &str,
) -> Result<usize, SchemaError> {
    Ok(optional_usize_field(v, path, name)?.unwrap_or(default))
}
fn optional_usize_field(
    v: Option<&Value>,
    path: &str,
    name: &str,
) -> Result<Option<usize>, SchemaError> {
    v.map(|x| {
        x.as_u64()
            .map(|n| n as usize)
            .ok_or_else(|| SchemaError(format!("{path}.{name} must be a nonnegative integer")))
    })
    .transpose()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub offset: usize,
    pub message: String,
}
impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}
impl std::error::Error for Diagnostic {}

#[derive(Debug, Clone)]
pub struct CompiledSchema {
    schema: Schema,
}
impl CompiledSchema {
    pub fn from_json(schema: &str) -> Result<Self, SchemaError> {
        let value: Value = serde_json::from_str(schema)
            .map_err(|e| SchemaError(format!("invalid schema JSON: {e}")))?;
        Ok(Self {
            schema: compile(&value, "$")?,
        })
    }
    pub fn machine(&self) -> Machine {
        Machine {
            schema: self.schema.clone(),
            bytes: Vec::new(),
            status: Status::ValidPrefix,
            parser: ParserState::default(),
        }
    }
    pub fn validate(&self, input: &[u8]) -> Result<(), Diagnostic> {
        let mut m = self.machine();
        m.advance(input)?;
        if !m.is_complete() {
            return Err(Diagnostic {
                offset: input.len(),
                message: "incomplete JSON value".into(),
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixStatus {
    ValidPrefix,
    Complete,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    ValidPrefix,
    Complete,
}
#[derive(Debug, Clone)]
pub struct Machine {
    schema: Schema,
    bytes: Vec<u8>,
    status: Status,
    parser: ParserState,
}
#[derive(Debug, Clone)]
pub struct Snapshot {
    bytes: Vec<u8>,
    status: Status,
    parser: ParserState,
}

#[derive(Debug, Clone, Default)]
struct ParserState {
    started: bool,
    string: bool,
    escape: bool,
    depth: usize,
    complete: bool,
}

impl Machine {
    pub fn advance(&mut self, input: &[u8]) -> Result<(), Diagnostic> {
        for &byte in input {
            let mut parser = self.parser.clone();
            if parser.complete && !byte.is_ascii_whitespace() {
                return Err(Diagnostic {
                    offset: self.bytes.len(),
                    message: "trailing data".into(),
                });
            }
            self.bytes.push(byte);
            match advance_prefix(&self.schema, &mut parser, byte, &self.bytes) {
                PrefixResult::Invalid(message) => {
                    self.bytes.pop();
                    return Err(Diagnostic {
                        offset: self.bytes.len(),
                        message,
                    });
                }
                PrefixResult::Prefix => self.status = Status::ValidPrefix,
                PrefixResult::Complete => self.status = Status::Complete,
            }
            self.parser = parser;
        }
        Ok(())
    }
    pub fn status(&self) -> PrefixStatus {
        if self.is_complete() {
            PrefixStatus::Complete
        } else {
            PrefixStatus::ValidPrefix
        }
    }
    pub fn is_complete(&self) -> bool {
        self.status == Status::Complete
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            bytes: self.bytes.clone(),
            status: self.status,
            parser: self.parser.clone(),
        }
    }
    pub fn restore(&mut self, snapshot: &Snapshot) {
        self.bytes.clone_from(&snapshot.bytes);
        self.status = snapshot.status;
        self.parser = snapshot.parser.clone();
    }
    pub fn legal_next_bytes(&self) -> Vec<(u8, u8)> {
        let mut legal = Vec::new();
        let mut run = None;
        for b in 0..=255u8 {
            let mut candidate = self.clone();
            let ok = candidate.advance(&[b]).is_ok();
            if ok {
                if run.is_none() {
                    run = Some(b);
                }
            } else if let Some(start) = run.take() {
                legal.push((start, b - 1));
            }
        }
        if let Some(start) = run {
            legal.push((start, 255));
        }
        legal
    }
    pub fn current_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

enum PrefixResult {
    Invalid(String),
    Prefix,
    Complete,
}
fn advance_prefix(
    schema: &Schema,
    parser: &mut ParserState,
    byte: u8,
    input: &[u8],
) -> PrefixResult {
    if byte >= 0x80 {
        // UTF-8 continuation bytes are checked together with the completed value below.
        let text = match std::str::from_utf8(input) {
            Ok(text) => text,
            Err(error) if error.error_len().is_none() => return PrefixResult::Prefix,
            Err(_) => return PrefixResult::Invalid("input is not UTF-8".into()),
        };
        if text.trim().is_empty() {
            return PrefixResult::Prefix;
        }
    }
    if !parser.started {
        if byte.is_ascii_whitespace() {
            return PrefixResult::Prefix;
        }
        parser.started = true;
        let text = String::from_utf8_lossy(input);
        if !could_match(schema, text.trim_start().as_bytes()) {
            return PrefixResult::Invalid("byte cannot begin a value allowed by schema".into());
        }
    }
    if parser.complete {
        return PrefixResult::Complete;
    }
    if parser.string {
        if parser.escape {
            parser.escape = false;
        } else if byte == b'\\' {
            parser.escape = true;
        } else if byte == b'"' {
            parser.string = false;
        }
    } else {
        match byte {
            b'"' => parser.string = true,
            b'{' | b'[' => parser.depth += 1,
            b'}' | b']' if parser.depth > 0 => parser.depth -= 1,
            _ => {}
        }
    }
    let text = match std::str::from_utf8(input) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => return PrefixResult::Prefix,
        Err(_) => return PrefixResult::Invalid("input is not UTF-8".into()),
    };
    if parser.depth == 0 && !parser.string && is_scalar_complete(text.trim_start()) {
        match serde_json::from_str::<Value>(text.trim_start()) {
            Ok(value) if matches_schema(schema, &value) => {
                parser.complete = true;
                return PrefixResult::Complete;
            }
            Ok(_) => return PrefixResult::Invalid("JSON value violates schema".into()),
            Err(_) => {}
        }
    }
    if !structurally_possible(schema, text.trim_start()) {
        return PrefixResult::Invalid("JSON value cannot satisfy schema".into());
    }
    match serde_json::from_str::<Value>(text.trim_start()) {
        Ok(value) if matches_schema(schema, &value) => {
            parser.complete = true;
            PrefixResult::Complete
        }
        Ok(_) => PrefixResult::Invalid("JSON value violates schema".into()),
        Err(error) if error.is_eof() || plausible_incomplete(text.trim_start()) => {
            PrefixResult::Prefix
        }
        Err(error) => PrefixResult::Invalid(format!("invalid JSON prefix: {error}")),
    }
}

fn is_scalar_complete(text: &str) -> bool {
    text.starts_with('"')
        || matches!(text, "true" | "false" | "null")
        || text.parse::<f64>().is_ok()
}

// Reject prefixes whose already closed structure cannot be completed under the schema.
fn structurally_possible(schema: &Schema, s: &str) -> bool {
    let bytes = s.as_bytes();
    match schema {
        Schema::Array { item, min, max } if bytes.first() == Some(&b'[') => {
            let mut depth = 0usize;
            let mut string = false;
            let mut escape = false;
            let mut commas = 0usize;
            let mut contents = false;
            for &b in &bytes[1..] {
                if string {
                    if escape {
                        escape = false;
                    } else if b == b'\\' {
                        escape = true;
                    } else if b == b'"' {
                        string = false;
                    }
                    continue;
                }
                match b {
                    b'"' => {
                        string = true;
                        contents = true;
                    }
                    b'[' | b'{' => {
                        depth += 1;
                        contents = true;
                    }
                    b']' | b'}' if depth > 0 => depth -= 1,
                    b']' if depth == 0 => {
                        let count = if contents { commas + 1 } else { 0 };
                        return count >= *min && max.is_none_or(|m| count <= m);
                    }
                    b',' if depth == 0 => {
                        commas += 1;
                        contents = true;
                    }
                    _ if !b.is_ascii_whitespace() => contents = true,
                    _ => {}
                }
            }
            if let Some(m) = max {
                if commas + usize::from(contents) > *m {
                    return false;
                }
            }
            let _ = item;
            true
        }
        Schema::Object {
            properties,
            required,
            additional,
            ..
        } if bytes.first() == Some(&b'{') => {
            let mut depth = 0usize;
            let mut string = false;
            let mut escape = false;
            let mut key_start = None;
            let mut keys = BTreeSet::new();
            for (i, &b) in bytes.iter().enumerate().skip(1) {
                if string {
                    if escape {
                        escape = false;
                    } else if b == b'\\' {
                        escape = true;
                    } else if b == b'"' {
                        string = false;
                        if depth == 0 {
                            if let Some(start) = key_start.take() {
                                if let Ok(k) = serde_json::from_slice::<String>(&bytes[start..=i]) {
                                    let rest = &s[i + 1..];
                                    if rest.trim_start().starts_with(':') {
                                        keys.insert(k);
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }
                match b {
                    b'"' if depth == 0 => {
                        string = true;
                        key_start = Some(i);
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' if depth > 0 => depth -= 1,
                    b'}' if depth == 0 => {
                        return keys
                            .iter()
                            .all(|k| properties.contains_key(k) || *additional)
                            && required.iter().all(|k| keys.contains(k))
                    }
                    _ => {}
                }
            }
            keys.iter()
                .all(|k| properties.contains_key(k) || *additional)
                && !keys
                    .iter()
                    .any(|k| !properties.contains_key(k) && !*additional)
        }
        _ => true,
    }
}
fn plausible_incomplete(s: &str) -> bool {
    let t = s.trim_end();
    t.ends_with(':')
        || t.ends_with(',')
        || t.ends_with('[')
        || t.ends_with('{')
        || t.ends_with('"')
        || t.ends_with('\\')
        || t.ends_with('-')
        || t.ends_with('.')
        || t.ends_with('e')
        || t.ends_with('E')
        || t.ends_with('+')
}
fn could_match(schema: &Schema, bytes: &[u8]) -> bool {
    let first = bytes.iter().copied().find(|c| !c.is_ascii_whitespace());
    match schema {
        Schema::Null => first.is_none_or(|c| c == b'n'),
        Schema::Bool => first.is_none_or(|c| c == b't' || c == b'f'),
        Schema::String(_) => first.is_none_or(|c| c == b'"'),
        Schema::Number { .. } => first.is_none_or(|c| c == b'-' || c.is_ascii_digit()),
        Schema::Array { .. } => first.is_none_or(|c| c == b'['),
        Schema::Object { .. } => first.is_none_or(|c| c == b'{'),
        Schema::Enum(v) => v
            .iter()
            .any(|x| x.to_string().as_bytes().starts_with(bytes)),
    }
}
fn matches_schema(schema: &Schema, value: &Value) -> bool {
    match schema {
        Schema::Null => value.is_null(),
        Schema::Bool => value.is_boolean(),
        Schema::String(e) => value
            .as_str()
            .is_some_and(|s| e.as_ref().is_none_or(|v| v.iter().any(|x| x == s))),
        Schema::Number { min, max, integer } => value.as_f64().is_some_and(|n| {
            (!integer || n.fract() == 0.0)
                && min.is_none_or(|m| n >= m)
                && max.is_none_or(|m| n <= m)
        }),
        Schema::Enum(v) => v.contains(value),
        Schema::Array { item, min, max } => value.as_array().is_some_and(|a| {
            a.len() >= *min
                && max.is_none_or(|m| a.len() <= m)
                && a.iter().all(|x| matches_schema(item, x))
        }),
        Schema::Object {
            properties,
            required,
            additional,
        } => value.as_object().is_some_and(|o| {
            required.iter().all(|k| o.contains_key(k))
                && o.iter().all(|(k, v)| {
                    properties
                        .get(k)
                        .map(|s| matches_schema(s, v))
                        .unwrap_or(*additional)
                })
        }),
    }
}

#[derive(Debug, Clone)]
pub struct TokenMask {
    pub legal: Vec<bool>,
}
pub struct TokenAdapter {
    token_bytes: Vec<Vec<u8>>,
}
impl TokenAdapter {
    pub fn new(token_bytes: Vec<Vec<u8>>) -> Self {
        Self { token_bytes }
    }
    pub fn mask(&self, machine: &Machine) -> TokenMask {
        TokenMask {
            legal: self
                .token_bytes
                .iter()
                .map(|t| {
                    let mut copy = machine.clone();
                    copy.advance(t).is_ok()
                })
                .collect(),
        }
    }
    pub fn advance(&self, machine: &mut Machine, token: usize) -> Result<(), Diagnostic> {
        let bytes = self.token_bytes.get(token).ok_or_else(|| Diagnostic {
            offset: machine.bytes.len(),
            message: "token id out of range".into(),
        })?;
        machine.advance(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn object_array_and_bounded_number_generation() {
        let s=CompiledSchema::from_json(r#"{"type":"object","properties":{"name":{"type":"string"},"n":{"type":"integer","minimum":1,"maximum":4},"xs":{"type":"array","items":{"type":"boolean"},"minItems":1,"maxItems":2}},"required":["name","n"]}"#).unwrap();
        for good in [
            br#"{"name":"a","n":2}"#.as_slice(),
            br#"{"name":"a","n":4,"xs":[true]}"#,
        ] {
            assert!(s.validate(good).is_ok());
        }
        assert!(s.validate(br#"{"name":"a","n":5}"#).is_err());
    }
    #[test]
    fn increments_masks_and_rolls_back() {
        let s = CompiledSchema::from_json(r#"{"type":"string"}"#).unwrap();
        let mut m = s.machine();
        m.advance(b"\"").unwrap();
        let snap = m.snapshot();
        let a = TokenAdapter::new(vec![b"a".to_vec(), b"\\q".to_vec()]);
        assert_eq!(a.mask(&m).legal, vec![true, false]);
        a.advance(&mut m, 0).unwrap();
        m.restore(&snap);
        assert_eq!(m.current_bytes(), b"\"");
    }
    #[test]
    fn rejects_closed_impossible_container_prefixes() {
        let object = CompiledSchema::from_json(
            r#"{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}"#,
        )
        .unwrap();
        let mut m = object.machine();
        assert!(m.advance(br#"{"unknown":1}"#).is_err());
        let array = CompiledSchema::from_json(
            r#"{"type":"array","items":{"type":"boolean"},"maxItems":1}"#,
        )
        .unwrap();
        assert!(array.validate(b"[true,false]").is_err());
    }
    #[test]
    fn unsupported_schema_construct_has_path_diagnostic() {
        let e = CompiledSchema::from_json(r#"{"type":"string","pattern":"x"}"#).unwrap_err();
        assert!(e.to_string().contains("unsupported keyword 'pattern'"));
    }
}
