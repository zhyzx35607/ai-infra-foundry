//! Bounded comparison of JSON-described key-value protocols.
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 1_048_576;
pub const MAX_JSON_DEPTH: usize = 32;
pub const MAX_JSON_NODES: usize = 100_000;
pub const MAX_OPERATIONS: usize = 256;
pub const MAX_FIELDS: usize = 128;
pub const MAX_ENUM_VALUES: usize = 256;
pub const MAX_TYPE_DEPTH: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(value) => Some(value),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(value) => Some(value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Number(value) if !value.contains(['.', 'e', 'E']) => value.parse().ok(),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(value) if !value.contains(['.', 'e', 'E']) => value.parse().ok(),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) => value.parse::<f64>().ok().filter(|v| v.is_finite()),
            _ => None,
        }
    }

    fn to_json(&self) -> String {
        match self {
            Self::Null => "null".to_string(),
            Self::Bool(value) => value.to_string(),
            Self::Number(value) => value.clone(),
            Self::String(value) => quote_json(value),
            Self::Array(values) => format!(
                "[{}]",
                values
                    .iter()
                    .map(Self::to_json)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Self::Object(values) => format!(
                "{{{}}}",
                values
                    .iter()
                    .map(|(key, value)| format!("{}:{}", quote_json(key), value.to_json()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

struct JsonParser<'a> {
    input: &'a [u8],
    at: usize,
    nodes: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(input: &'a [u8]) -> Result<JsonValue, String> {
        std::str::from_utf8(input).map_err(|error| {
            format!("invalid schema JSON: input is not UTF-8 at byte {}", error.valid_up_to())
        })?;
        let mut parser = Self {
            input,
            at: 0,
            nodes: 0,
        };
        parser.whitespace();
        let value = parser.value(0)?;
        parser.whitespace();
        if parser.at != input.len() {
            return Err(parser.error("trailing data after top-level JSON value"));
        }
        Ok(value)
    }

    fn error(&self, message: &str) -> String {
        format!("invalid schema JSON at byte {}: {message}", self.at)
    }

    fn whitespace(&mut self) {
        while self
            .input
            .get(self.at)
            .is_some_and(|byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
        {
            self.at += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.error("JSON nesting limit exceeded"));
        }
        self.nodes += 1;
        if self.nodes > MAX_JSON_NODES {
            return Err(self.error("JSON node limit exceeded"));
        }
        self.whitespace();
        match self.input.get(self.at).copied() {
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => self.string().map(JsonValue::String),
            Some(b't') => self.keyword(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.keyword(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.keyword(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("expected a JSON value")),
            None => Err(self.error("unexpected end of input")),
        }
    }

    fn object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.at += 1;
        self.whitespace();
        let mut values = BTreeMap::new();
        if self.consume(b'}') {
            return Ok(JsonValue::Object(values));
        }
        loop {
            self.whitespace();
            if self.input.get(self.at) != Some(&b'"') {
                return Err(self.error("object key must be a string"));
            }
            let key = self.string()?;
            self.whitespace();
            if !self.consume(b':') {
                return Err(self.error("expected ':' after object key"));
            }
            let value = self.value(depth)?;
            if values.insert(key.clone(), value).is_some() {
                return Err(self.error(&format!("duplicate object key {key:?}")));
            }
            self.whitespace();
            if self.consume(b'}') {
                break;
            }
            if !self.consume(b',') {
                return Err(self.error("expected ',' or '}' in object"));
            }
        }
        Ok(JsonValue::Object(values))
    }

    fn array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.at += 1;
        self.whitespace();
        let mut values = Vec::new();
        if self.consume(b']') {
            return Ok(JsonValue::Array(values));
        }
        loop {
            values.push(self.value(depth)?);
            self.whitespace();
            if self.consume(b']') {
                break;
            }
            if !self.consume(b',') {
                return Err(self.error("expected ',' or ']' in array"));
            }
        }
        Ok(JsonValue::Array(values))
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut value = String::new();
        while let Some(byte) = self.input.get(self.at).copied() {
            match byte {
                b'"' => {
                    self.at += 1;
                    return Ok(value);
                }
                b'\\' => {
                    self.at += 1;
                    let escaped = self
                        .input
                        .get(self.at)
                        .copied()
                        .ok_or_else(|| self.error("incomplete string escape"))?;
                    self.at += 1;
                    match escaped {
                        b'"' => value.push('"'),
                        b'\\' => value.push('\\'),
                        b'/' => value.push('/'),
                        b'b' => value.push('\u{0008}'),
                        b'f' => value.push('\u{000c}'),
                        b'n' => value.push('\n'),
                        b'r' => value.push('\r'),
                        b't' => value.push('\t'),
                        b'u' => value.push(self.unicode_escape()?),
                        _ => return Err(self.error("invalid string escape")),
                    }
                }
                0..=0x1f => return Err(self.error("unescaped control character in string")),
                _ => {
                    let tail = std::str::from_utf8(&self.input[self.at..])
                        .map_err(|_| self.error("invalid UTF-8 in string"))?;
                    let ch = tail
                        .chars()
                        .next()
                        .ok_or_else(|| self.error("unexpected end of string"))?;
                    self.at += ch.len_utf8();
                    value.push(ch);
                }
            }
        }
        Err(self.error("unterminated string"))
    }

    fn unicode_escape(&mut self) -> Result<char, String> {
        let first = self.hex_quad()?;
        let scalar = if (0xd800..=0xdbff).contains(&first) {
            if self.input.get(self.at..self.at + 2) != Some(b"\\u") {
                return Err(self.error("high surrogate without low surrogate"));
            }
            self.at += 2;
            let second = self.hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&second) {
                return Err(self.error("invalid low surrogate"));
            }
            0x1_0000 + (((first as u32 - 0xd800) << 10) | (second as u32 - 0xdc00))
        } else if (0xdc00..=0xdfff).contains(&first) {
            return Err(self.error("low surrogate without high surrogate"));
        } else {
            first as u32
        };
        char::from_u32(scalar).ok_or_else(|| self.error("invalid Unicode scalar"))
    }

    fn hex_quad(&mut self) -> Result<u16, String> {
        let mut value = 0_u16;
        for _ in 0..4 {
            let digit = self
                .input
                .get(self.at)
                .and_then(|byte| (*byte as char).to_digit(16))
                .ok_or_else(|| self.error("invalid Unicode escape"))?;
            value = (value << 4) | digit as u16;
            self.at += 1;
        }
        Ok(value)
    }

    fn number(&mut self) -> Result<JsonValue, String> {
        let start = self.at;
        self.consume(b'-');
        match self.input.get(self.at) {
            Some(b'0') => {
                self.at += 1;
                if self.input.get(self.at).is_some_and(u8::is_ascii_digit) {
                    return Err(self.error("leading zero in number"));
                }
            }
            Some(b'1'..=b'9') => {
                self.at += 1;
                while self.input.get(self.at).is_some_and(u8::is_ascii_digit) {
                    self.at += 1;
                }
            }
            _ => return Err(self.error("invalid number")),
        }
        if self.consume(b'.') {
            let fraction_start = self.at;
            while self.input.get(self.at).is_some_and(u8::is_ascii_digit) {
                self.at += 1;
            }
            if self.at == fraction_start {
                return Err(self.error("fraction requires a digit"));
            }
        }
        if self.input.get(self.at).is_some_and(|byte| matches!(byte, b'e' | b'E')) {
            self.at += 1;
            if self.input.get(self.at).is_some_and(|byte| matches!(byte, b'+' | b'-')) {
                self.at += 1;
            }
            let exponent_start = self.at;
            while self.input.get(self.at).is_some_and(u8::is_ascii_digit) {
                self.at += 1;
            }
            if self.at == exponent_start {
                return Err(self.error("exponent requires a digit"));
            }
        }
        let number = std::str::from_utf8(&self.input[start..self.at])
            .map_err(|_| self.error("invalid number encoding"))?;
        Ok(JsonValue::Number(number.to_string()))
    }

    fn keyword(&mut self, keyword: &[u8], value: JsonValue) -> Result<JsonValue, String> {
        if self.input.get(self.at..self.at + keyword.len()) == Some(keyword) {
            self.at += keyword.len();
            Ok(value)
        } else {
            Err(self.error("invalid JSON literal"))
        }
    }

    fn consume(&mut self, byte: u8) -> bool {
        if self.input.get(self.at) == Some(&byte) {
            self.at += 1;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug)]
pub struct Schema {
    pub version: u32,
    pub unknown_fields: UnknownFields,
    pub operations: BTreeMap<String, Operation>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnknownFields {
    #[default]
    Ignore,
    Reject,
}

#[derive(Clone, Debug, Default)]
pub struct Operation {
    pub request: Message,
    pub response: Message,
    pub errors: BTreeMap<String, Message>,
}

#[derive(Clone, Debug, Default)]
pub struct Message {
    pub fields: BTreeMap<String, Field>,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub kind: TypeSpec,
    pub required: bool,
    pub default: Option<JsonValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeSpec {
    Named(String),
    Detailed {
        kind: String,
        values: Vec<String>,
        items: Option<Box<TypeSpec>>,
    },
}

impl TypeSpec {
    fn kind(&self) -> &str {
        match self {
            Self::Named(kind) | Self::Detailed { kind, .. } => kind,
        }
    }

    fn values(&self) -> &[String] {
        match self {
            Self::Named(_) => &[],
            Self::Detailed { values, .. } => values,
        }
    }

    fn items(&self) -> Option<&TypeSpec> {
        match self {
            Self::Named(_) => None,
            Self::Detailed { items, .. } => items.as_deref(),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Named(kind) => kind.clone(),
            Self::Detailed { kind, values, .. } if kind == "enum" => {
                format!("enum{{{}}}", values.join(","))
            }
            Self::Detailed { kind, items, .. } if kind == "array" => items
                .as_deref()
                .map_or_else(|| "array<any>".to_string(), |item| format!("array<{}>", item.describe())),
            Self::Detailed { kind, .. } => kind.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
    OldClientNewServer,
    NewClientOldServer,
    OldServerNewClient,
    NewServerOldClient,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OldClientNewServer => "old_client_to_new_server",
            Self::NewClientOldServer => "new_client_to_old_server",
            Self::OldServerNewClient => "old_server_to_new_client",
            Self::NewServerOldClient => "new_server_to_old_client",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Breaking,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Breaking => "breaking",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub operation: String,
    pub direction: Direction,
    pub severity: Severity,
    pub code: String,
    pub evidence: String,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub baseline_version: u32,
    pub candidate_version: u32,
    pub compatible: bool,
    pub findings: Vec<Finding>,
}

pub fn parse(input: &[u8]) -> Result<Schema, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("schema exceeds {MAX_INPUT_BYTES} byte limit"));
    }
    let root = JsonParser::parse(input)?;
    let schema = parse_schema(&root)?;
    validate(&schema)?;
    Ok(schema)
}

fn parse_schema(value: &JsonValue) -> Result<Schema, String> {
    let object = object(value, "schema")?;
    ensure_keys(object, &["version", "unknown_fields", "operations"], "schema")?;
    let version = required(object, "version", "schema")?
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .ok_or_else(|| "schema.version must be a positive 32-bit integer".to_string())?;
    let unknown_fields = match object.get("unknown_fields") {
        None => UnknownFields::Ignore,
        Some(JsonValue::String(value)) if value == "ignore" => UnknownFields::Ignore,
        Some(JsonValue::String(value)) if value == "reject" => UnknownFields::Reject,
        Some(_) => return Err("schema.unknown_fields must be 'ignore' or 'reject'".into()),
    };
    let raw_operations = object(required(object, "operations", "schema")?, "schema.operations")?;
    let mut operations = BTreeMap::new();
    for (name, value) in raw_operations {
        operations.insert(name.clone(), parse_operation(value, name)?);
    }
    Ok(Schema {
        version,
        unknown_fields,
        operations,
    })
}

fn parse_operation(value: &JsonValue, name: &str) -> Result<Operation, String> {
    let object = object(value, &format!("operation {name}"))?;
    ensure_keys(object, &["request", "response", "errors"], &format!("operation {name}"))?;
    let request = object
        .get("request")
        .map(|value| parse_message(value, &format!("operation {name} request")))
        .transpose()?
        .unwrap_or_default();
    let response = object
        .get("response")
        .map(|value| parse_message(value, &format!("operation {name} response")))
        .transpose()?
        .unwrap_or_default();
    let mut errors = BTreeMap::new();
    if let Some(value) = object.get("errors") {
        for (error_name, message) in object(value, &format!("operation {name} errors"))? {
            errors.insert(
                error_name.clone(),
                parse_message(message, &format!("operation {name} error {error_name}"))?,
            );
        }
    }
    Ok(Operation {
        request,
        response,
        errors,
    })
}

fn parse_message(value: &JsonValue, context: &str) -> Result<Message, String> {
    let object = object(value, context)?;
    ensure_keys(object, &["fields"], context)?;
    let mut fields = BTreeMap::new();
    if let Some(value) = object.get("fields") {
        for (name, field) in object(value, &format!("{context}.fields"))? {
            fields.insert(name.clone(), parse_field(field, &format!("{context}.{name}"))?);
        }
    }
    Ok(Message { fields })
}

fn parse_field(value: &JsonValue, context: &str) -> Result<Field, String> {
    let object = object(value, context)?;
    ensure_keys(object, &["type", "required", "default"], context)?;
    let kind = parse_type(required(object, "type", context)?, &format!("{context}.type"))?;
    let required = match object.get("required") {
        None => false,
        Some(JsonValue::Bool(value)) => *value,
        Some(_) => return Err(format!("{context}.required must be a boolean")),
    };
    let default = match object.get("default") {
        None => None,
        Some(JsonValue::Null) => {
            return Err(format!(
                "{context}.default cannot be null without a nullable type"
            ));
        }
        Some(value) => Some(value.clone()),
    };
    Ok(Field {
        kind,
        required,
        default,
    })
}

fn parse_type(value: &JsonValue, context: &str) -> Result<TypeSpec, String> {
    match value {
        JsonValue::String(kind) => Ok(TypeSpec::Named(kind.clone())),
        JsonValue::Object(object) => {
            ensure_keys(object, &["kind", "values", "items"], context)?;
            let kind = required(object, "kind", context)?
                .as_str()
                .ok_or_else(|| format!("{context}.kind must be a string"))?
                .to_string();
            let mut values = Vec::new();
            if let Some(value) = object.get("values") {
                for member in array(value, &format!("{context}.values"))? {
                    values.push(
                        member
                            .as_str()
                            .ok_or_else(|| format!("{context}.values entries must be strings"))?
                            .to_string(),
                    );
                }
            }
            let items = object
                .get("items")
                .map(|value| parse_type(value, &format!("{context}.items")))
                .transpose()?
                .map(Box::new);
            Ok(TypeSpec::Detailed {
                kind,
                values,
                items,
            })
        }
        _ => Err(format!("{context} must be a type name or type object")),
    }
}

fn object<'a>(value: &'a JsonValue, context: &str) -> Result<&'a BTreeMap<String, JsonValue>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{context} must be an object"))
}

fn array<'a>(value: &'a JsonValue, context: &str) -> Result<&'a [JsonValue], String> {
    value
        .as_array()
        .ok_or_else(|| format!("{context} must be an array"))
}

fn required<'a>(
    object: &'a BTreeMap<String, JsonValue>,
    key: &str,
    context: &str,
) -> Result<&'a JsonValue, String> {
    object
        .get(key)
        .ok_or_else(|| format!("{context}.{key} is required"))
}

fn ensure_keys(
    object: &BTreeMap<String, JsonValue>,
    allowed: &[&str],
    context: &str,
) -> Result<(), String> {
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("{context} contains unsupported key {key:?}"));
    }
    Ok(())
}

fn validate(schema: &Schema) -> Result<(), String> {
    if schema.version == 0 {
        return Err("version must be positive".into());
    }
    if schema.operations.len() > MAX_OPERATIONS {
        return Err(format!("operation count exceeds {MAX_OPERATIONS}"));
    }
    for (operation, spec) in &schema.operations {
        valid_name(operation)?;
        if spec.errors.len() > MAX_ENUM_VALUES {
            return Err(format!("operation {operation}: too many error variants"));
        }
        validate_fields(operation, "request", &spec.request)?;
        validate_fields(operation, "response", &spec.response)?;
        for (error, message) in &spec.errors {
            valid_name(error)?;
            validate_fields(operation, &format!("errors.{error}"), message)?;
        }
    }
    Ok(())
}

fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-')
    {
        return Err(format!("invalid name {name:?}"));
    }
    Ok(())
}

fn validate_fields(operation: &str, section: &str, message: &Message) -> Result<(), String> {
    if message.fields.len() > MAX_FIELDS {
        return Err(format!("operation {operation} {section}: too many fields"));
    }
    for (name, field) in &message.fields {
        valid_name(name)?;
        validate_type(operation, section, name, &field.kind, 0)?;
        if let Some(default) = &field.default {
            if !value_matches_type(default, &field.kind, 0) {
                return Err(format!(
                    "operation {operation} {section}.{name}: default does not match type {}",
                    field.kind.describe()
                ));
            }
        }
    }
    Ok(())
}

fn validate_type(
    operation: &str,
    section: &str,
    field: &str,
    ty: &TypeSpec,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_TYPE_DEPTH {
        return Err(format!(
            "operation {operation} {section}.{field}: type nesting exceeds {MAX_TYPE_DEPTH}"
        ));
    }
    let kind = ty.kind();
    if !["string", "bytes", "bool", "int", "uint", "float", "object", "array", "enum"]
        .contains(&kind)
    {
        return Err(format!(
            "operation {operation} {section}.{field}: unknown type {kind:?}"
        ));
    }
    match ty {
        TypeSpec::Named(_) if kind == "enum" => Err(format!(
            "operation {operation} {section}.{field}: enum type requires a values list"
        )),
        TypeSpec::Named(_) => Ok(()),
        TypeSpec::Detailed { values, items, .. } if kind == "enum" => {
            if values.is_empty() || values.len() > MAX_ENUM_VALUES {
                return Err(format!(
                    "operation {operation} {section}.{field}: enum must have 1..={MAX_ENUM_VALUES} values"
                ));
            }
            let unique: BTreeSet<_> = values.iter().collect();
            if unique.len() != values.len() {
                return Err(format!("operation {operation} {section}.{field}: duplicate enum value"));
            }
            if values.iter().any(|value| valid_name(value).is_err()) {
                return Err(format!("operation {operation} {section}.{field}: invalid enum value"));
            }
            if items.is_some() {
                return Err(format!("operation {operation} {section}.{field}: enum cannot declare array items"));
            }
            Ok(())
        }
        TypeSpec::Detailed { values, items, .. } if kind == "array" => {
            if !values.is_empty() {
                return Err(format!("operation {operation} {section}.{field}: array cannot declare enum values"));
            }
            if let Some(item) = items {
                validate_type(operation, section, field, item, depth + 1)?;
            }
            Ok(())
        }
        TypeSpec::Detailed { values, items, .. } => {
            if !values.is_empty() || items.is_some() {
                return Err(format!("operation {operation} {section}.{field}: type {kind:?} cannot declare values or items"));
            }
            Ok(())
        }
    }
}

fn value_matches_type(value: &JsonValue, ty: &TypeSpec, depth: usize) -> bool {
    if depth > MAX_TYPE_DEPTH {
        return false;
    }
    match ty.kind() {
        "string" | "bytes" => value.as_str().is_some(),
        "bool" => value.as_bool().is_some(),
        "int" => value.as_i64().is_some(),
        "uint" => value.as_u64().is_some(),
        "float" => value.as_f64().is_some(),
        "object" => value.as_object().is_some(),
        "array" => value.as_array().is_some_and(|items| {
            ty.items().is_none_or(|item_type| {
                items
                    .iter()
                    .all(|item| value_matches_type(item, item_type, depth + 1))
            })
        }),
        "enum" => value.as_str().is_some_and(|value_name| {
            ty.values().iter().any(|candidate| candidate == value_name)
        }),
        _ => false,
    }
}

#[derive(Clone, Copy)]
struct Flow {
    direction: Direction,
    producer_old: bool,
    request: bool,
}

const FLOWS: [Flow; 4] = [
    Flow {
        direction: Direction::OldClientNewServer,
        producer_old: true,
        request: true,
    },
    Flow {
        direction: Direction::NewClientOldServer,
        producer_old: false,
        request: true,
    },
    Flow {
        direction: Direction::OldServerNewClient,
        producer_old: true,
        request: false,
    },
    Flow {
        direction: Direction::NewServerOldClient,
        producer_old: false,
        request: false,
    },
];

pub fn compare(old: &Schema, new: &Schema) -> Report {
    let mut findings = Vec::new();
    let operation_names: BTreeSet<_> = old.operations.keys().chain(new.operations.keys()).collect();
    for operation_name in operation_names {
        match (old.operations.get(operation_name), new.operations.get(operation_name)) {
            (Some(old_operation), Some(new_operation)) => {
                for flow in FLOWS {
                    let (producer, consumer, receiver_policy) = if flow.producer_old {
                        (old_operation, new_operation, new.unknown_fields)
                    } else {
                        (new_operation, old_operation, old.unknown_fields)
                    };
                    let (producer_message, consumer_message, section) = if flow.request {
                        (&producer.request, &consumer.request, "request")
                    } else {
                        (&producer.response, &consumer.response, "response")
                    };
                    analyze_message(
                        &mut findings,
                        operation_name,
                        section,
                        producer_message,
                        consumer_message,
                        flow,
                        receiver_policy,
                    );
                    if !flow.request {
                        analyze_error_variants(
                            &mut findings,
                            operation_name,
                            producer,
                            consumer,
                            flow,
                            receiver_policy,
                        );
                    }
                }
            }
            (Some(_), None) => push(
                &mut findings,
                operation_name,
                Direction::OldClientNewServer,
                Severity::Breaking,
                "operation_removed",
                "baseline operation is absent from candidate",
            ),
            (None, Some(_)) => push(
                &mut findings,
                operation_name,
                Direction::NewClientOldServer,
                Severity::Breaking,
                "operation_added",
                "candidate operation is unknown to baseline server",
            ),
            (None, None) => unreachable!("operation name came from one schema"),
        }
    }
    findings.sort_by(|a, b| {
        (&a.operation, &a.direction, &a.code, &a.evidence).cmp(&(
            &b.operation,
            &b.direction,
            &b.code,
            &b.evidence,
        ))
    });
    Report {
        baseline_version: old.version,
        candidate_version: new.version,
        compatible: !findings
            .iter()
            .any(|finding| finding.severity == Severity::Breaking),
        findings,
    }
}

fn analyze_message(
    out: &mut Vec<Finding>,
    operation: &str,
    section: &str,
    producer: &Message,
    consumer: &Message,
    flow: Flow,
    receiver_policy: UnknownFields,
) {
    let field_names: BTreeSet<_> = producer.fields.keys().chain(consumer.fields.keys()).collect();
    for name in field_names {
        let evidence_prefix = format!("{section}.{name}");
        match (producer.fields.get(name), consumer.fields.get(name)) {
            (Some(source), Some(target)) => {
                if let Some(issue) = type_issue(&source.kind, &target.kind) {
                    let (code, evidence) = match issue {
                        TypeIssue::Mismatch => (
                            "field_type_changed",
                            format!(
                                "{evidence_prefix}: producer type {} is not accepted as receiver type {}",
                                source.kind.describe(),
                                target.kind.describe()
                            ),
                        ),
                        TypeIssue::EnumValues(values) => (
                            "enum_value_unsupported",
                            format!(
                                "{evidence_prefix}: producer may send enum value(s) {} not accepted by receiver",
                                values.join(",")
                            ),
                        ),
                    };
                    push(out, operation, flow.direction, Severity::Breaking, code, &evidence);
                }
                if !source.required && target.required {
                    push(
                        out,
                        operation,
                        flow.direction,
                        Severity::Breaking,
                        "field_became_required",
                        &format!("{evidence_prefix}: producer may omit a field required by receiver"),
                    );
                }
                if !defaults_equal(&source.kind, source.default.as_ref(), target.default.as_ref()) {
                    let (baseline, candidate) = if flow.producer_old {
                        (source.default.as_ref(), target.default.as_ref())
                    } else {
                        (target.default.as_ref(), source.default.as_ref())
                    };
                    push(
                        out,
                        operation,
                        flow.direction,
                        Severity::Warning,
                        "default_changed",
                        &format!(
                            "{evidence_prefix}: baseline default {} differs from candidate default {}",
                            display_default(baseline),
                            display_default(candidate)
                        ),
                    );
                }
            }
            (Some(_), None) if receiver_policy == UnknownFields::Reject => push(
                out,
                operation,
                flow.direction,
                Severity::Breaking,
                "field_removed",
                &format!("{evidence_prefix}: receiver rejects producer field because unknown_fields is reject"),
            ),
            (None, Some(target)) if target.required => push(
                out,
                operation,
                flow.direction,
                Severity::Breaking,
                "required_field_added",
                &format!("{evidence_prefix}: producer does not define required receiver field"),
            ),
            (None, Some(target)) if target.default.is_some() => {
                let (baseline, candidate) = if flow.producer_old {
                    (None, target.default.as_ref())
                } else {
                    (target.default.as_ref(), None)
                };
                push(
                    out,
                    operation,
                    flow.direction,
                    Severity::Warning,
                    "default_introduced",
                    &format!(
                        "{evidence_prefix}: an omitted field receives baseline default {} and candidate default {}",
                        display_default(baseline),
                        display_default(candidate)
                    ),
                );
            }
            _ => {}
        }
    }
}

fn analyze_error_variants(
    out: &mut Vec<Finding>,
    operation: &str,
    producer: &Operation,
    consumer: &Operation,
    flow: Flow,
    receiver_policy: UnknownFields,
) {
    let variants: BTreeSet<_> = producer.errors.keys().chain(consumer.errors.keys()).collect();
    for variant in variants {
        match (producer.errors.get(variant), consumer.errors.get(variant)) {
            (Some(producer_payload), Some(consumer_payload)) => analyze_message(
                out,
                operation,
                &format!("errors.{variant}"),
                producer_payload,
                consumer_payload,
                flow,
                receiver_policy,
            ),
            (Some(_), None) => push(
                out,
                operation,
                flow.direction,
                Severity::Breaking,
                "error_variant_unsupported",
                &format!("producer may send error variant '{variant}' unknown to receiver"),
            ),
            (None, Some(_)) => {}
            (None, None) => unreachable!("error variant came from one operation"),
        }
    }
}

enum TypeIssue {
    Mismatch,
    EnumValues(Vec<String>),
}

fn type_issue(producer: &TypeSpec, consumer: &TypeSpec) -> Option<TypeIssue> {
    if producer.kind() != consumer.kind() {
        return Some(TypeIssue::Mismatch);
    }
    match producer.kind() {
        "enum" => {
            let accepted: BTreeSet<_> = consumer.values().iter().collect();
            let unsupported: Vec<_> = producer
                .values()
                .iter()
                .filter(|value| !accepted.contains(value))
                .cloned()
                .collect();
            (!unsupported.is_empty()).then_some(TypeIssue::EnumValues(unsupported))
        }
        "array" => match (producer.items(), consumer.items()) {
            (Some(source), Some(target)) => type_issue(source, target),
            (None, None) => None,
            _ => Some(TypeIssue::Mismatch),
        },
        _ => None,
    }
}

fn defaults_equal(ty: &TypeSpec, a: Option<&JsonValue>, b: Option<&JsonValue>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) if ty.kind() == "float" => a.as_f64() == b.as_f64(),
        (Some(a), Some(b)) if ty.kind() == "int" => a.as_i64() == b.as_i64(),
        (Some(a), Some(b)) if ty.kind() == "uint" => a.as_u64() == b.as_u64(),
        (Some(a), Some(b)) if ty.kind() == "array" => values_equal_for_type(ty.items(), a, b),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn values_equal_for_type(ty: Option<&TypeSpec>, a: &JsonValue, b: &JsonValue) -> bool {
    let (Some(ty), Some(a_items), Some(b_items)) = (ty, a.as_array(), b.as_array()) else {
        return a == b;
    };
    a_items.len() == b_items.len()
        && a_items
            .iter()
            .zip(b_items)
            .all(|(a, b)| defaults_equal(ty, Some(a), Some(b)))
}

fn display_default(value: Option<&JsonValue>) -> String {
    value.map_or_else(|| "<none>".into(), JsonValue::to_json)
}

fn push(
    out: &mut Vec<Finding>,
    operation: &str,
    direction: Direction,
    severity: Severity,
    code: &str,
    evidence: &str,
) {
    out.push(Finding {
        operation: operation.into(),
        direction,
        severity,
        code: code.into(),
        evidence: evidence.into(),
    });
}

pub fn quote_json(value: &str) -> String {
    let mut output = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character < ' ' => output.push_str(&format!("\\u{:04x}", character as u32)),
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

pub fn report_json(report: &Report) -> String {
    let findings = report
        .findings
        .iter()
        .map(|finding| {
            format!(
                "{{\"operation\":{},\"direction\":{},\"severity\":{},\"code\":{},\"evidence\":{}}}",
                quote_json(&finding.operation),
                quote_json(finding.direction.as_str()),
                quote_json(finding.severity.as_str()),
                quote_json(&finding.code),
                quote_json(&finding.evidence)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"baseline_version\":{},\"candidate_version\":{},\"compatible\":{},\"findings\":[{}]}}",
        report.baseline_version, report.candidate_version, report.compatible, findings
    )
}
