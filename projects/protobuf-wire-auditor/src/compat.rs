use prost::Message as ProstMessage;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_NESTING: usize = 128;
pub const MAX_DECLARATIONS: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub number: i32,
    pub kind: String,
    pub cardinality: String,
    pub oneof: Option<String>,
    pub packed: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedRange {
    pub start: i32,
    pub end: i32,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub name: String,
    pub fields: BTreeMap<i32, Field>,
    pub reserved_ranges: Vec<ReservedRange>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enum {
    pub name: String,
    pub values: BTreeMap<String, i32>,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Descriptor {
    pub messages: BTreeMap<String, Message>,
    pub enums: BTreeMap<String, Enum>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub severity: String,
    pub path: String,
    pub message: String,
    pub old: Option<FieldContext>,
    pub new: Option<FieldContext>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DirectionalResult {
    pub direction: String,
    pub status: String,
    pub compatible: bool,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub old_to_new: DirectionalResult,
    pub new_to_old: DirectionalResult,
}

pub fn report(old: &Descriptor, new: &Descriptor) -> CompatibilityReport {
    fn direction(label: &str, findings: Vec<Finding>) -> DirectionalResult {
        let breaking = findings
            .iter()
            .any(|finding| finding.severity == "breaking");
        let warning = findings.iter().any(|finding| finding.severity == "warning");
        DirectionalResult {
            direction: label.into(),
            status: if breaking {
                "breaking"
            } else if warning {
                "warning"
            } else {
                "compatible"
            }
            .into(),
            compatible: !breaking,
            findings,
        }
    }
    CompatibilityReport {
        old_to_new: direction("old_to_new", analyze(old, new)),
        new_to_old: direction("new_to_old", analyze(new, old)),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UsageSummary {
    pub number: i32,
    pub name: String,
    pub occurrences: usize,
    pub observed_wire_types: Vec<u8>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WireFinding {
    pub code: String,
    pub field_number: u32,
    pub observed_wire_type: u8,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WireAudit {
    pub message: String,
    pub fields: Vec<UsageSummary>,
    pub unknown_field_occurrences: usize,
    pub findings: Vec<WireFinding>,
}

/// Match a parsed wire stream against one descriptor message. Length-delimited payloads
/// remain opaque unless schema information identifies a nested message, avoiding guesses.
pub fn audit_wire(
    descriptor: &Descriptor,
    message: &str,
    wire: &[crate::Field],
) -> Result<WireAudit, AuditError> {
    let schema = descriptor
        .messages
        .get(message)
        .ok_or_else(|| err(format!("unknown message {message}")))?;
    let mut counts: BTreeMap<i32, (usize, BTreeMap<u8, usize>)> = schema
        .fields
        .keys()
        .map(|n| (*n, (0, BTreeMap::new())))
        .collect();
    let mut findings = Vec::new();
    let mut unknown = 0;
    for observed in wire {
        let Some(declared) = schema.fields.get(&(observed.number as i32)) else {
            unknown += 1;
            findings.push(WireFinding {
                code: "unknown_field".into(),
                field_number: observed.number,
                observed_wire_type: observed.wire_type,
                message: "field number is not declared by this schema".into(),
            });
            continue;
        };
        let entry = counts
            .get_mut(&declared.number)
            .expect("schema field count initialized");
        entry.0 += 1;
        *entry.1.entry(observed.wire_type).or_default() += 1;
        let expected = wire_family(&declared.kind);
        // Protobuf parsers accept the packed (wire type 2) representation for
        // every repeated packable scalar, including fixed32/fixed64 families.
        let packed_ok = declared.cardinality == "repeated"
            && matches!(expected, 0 | 1 | 5)
            && observed.wire_type == 2;
        if observed.wire_type != expected && !packed_ok {
            findings.push(WireFinding {
                code: "wire_type_mismatch".into(),
                field_number: observed.number,
                observed_wire_type: observed.wire_type,
                message: format!(
                    "field '{}' expects wire type {expected}, observed {}",
                    declared.name, observed.wire_type
                ),
            });
        }
    }
    let fields = schema
        .fields
        .values()
        .map(|f| {
            let (occurrences, observed) = &counts[&f.number];
            UsageSummary {
                number: f.number,
                name: f.name.clone(),
                occurrences: *occurrences,
                observed_wire_types: observed.keys().copied().collect(),
            }
        })
        .collect();
    findings.sort_by_key(|f| (f.field_number, f.code.clone(), f.observed_wire_type));
    Ok(WireAudit {
        message: message.into(),
        fields,
        unknown_field_occurrences: unknown,
        findings,
    })
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FieldContext {
    pub name: String,
    pub number: i32,
    pub kind: String,
    pub cardinality: String,
    pub oneof: Option<String>,
    pub packed: Option<bool>,
}

#[derive(Debug)]
pub struct AuditError(String);
impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AuditError {}
fn err(s: impl Into<String>) -> AuditError {
    AuditError(s.into())
}

/// Parse normalized descriptor JSON or a protoc FileDescriptorSet JSON document.
pub fn parse_descriptor(input: &[u8]) -> Result<Descriptor, AuditError> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(err(format!(
            "resource limit: input exceeds {} bytes",
            MAX_INPUT_BYTES
        )));
    }
    let root: Value = match std::str::from_utf8(input)
        .ok()
        .and_then(|text| serde_json::from_str(text).ok())
    {
        Some(json) => json,
        None => {
            crate::descriptor::validate_binary_descriptor(input).map_err(err)?;
            let binary = prost_types::FileDescriptorSet::decode(input).map_err(|e| {
                err(format!(
                    "parse error: invalid JSON or binary FileDescriptorSet: {e}"
                ))
            })?;
            binary_descriptor_json(binary)
        }
    };
    check_depth(&root, 0)?;
    let mut out = Descriptor::default();
    let mut count = 0usize;
    if let Some(files) = root.get("file").and_then(Value::as_array) {
        for file in files {
            let package = file.get("package").and_then(Value::as_str).unwrap_or("");
            let prefix = if package.is_empty() {
                String::new()
            } else {
                format!("{package}.")
            };
            parse_file_scope(file, &prefix, &mut out, &mut count)?;
        }
    } else if root.get("messages").is_some() || root.get("enums").is_some() {
        let package = root.get("package").and_then(Value::as_str).unwrap_or("");
        let prefix = if package.is_empty() {
            String::new()
        } else {
            format!("{package}.")
        };
        parse_normalized_scope(&root, &prefix, &mut out, &mut count)?;
    } else {
        return Err(err("parse error: expected FileDescriptorSet JSON with 'file' or normalized descriptor JSON with 'messages'"));
    }
    Ok(out)
}

fn binary_descriptor_json(set: prost_types::FileDescriptorSet) -> Value {
    use prost_types::{field_descriptor_proto::Type, FieldDescriptorProto, FileDescriptorProto};

    fn enum_json(value: prost_types::EnumDescriptorProto) -> Value {
        serde_json::json!({
            "name": value.name.unwrap_or_default(),
            "value": value.value.into_iter().map(|item| serde_json::json!({
                "name": item.name.unwrap_or_default(),
                "number": item.number.unwrap_or_default()
            })).collect::<Vec<_>>()
        })
    }
    fn message_json(value: prost_types::DescriptorProto) -> Value {
        serde_json::json!({
            "name": value.name.unwrap_or_default(),
            "field": value.field.into_iter().map(field_json).collect::<Vec<_>>(),
            "reservedRange": value.reserved_range.into_iter().map(|range| serde_json::json!({"start": range.start.unwrap_or_default(), "end": range.end.unwrap_or_default()})).collect::<Vec<_>>(),
            "oneofDecl": value.oneof_decl.into_iter().map(|decl| serde_json::json!({"name": decl.name.unwrap_or_default()})).collect::<Vec<_>>(),
            "nestedType": value.nested_type.into_iter().map(message_json).collect::<Vec<_>>(),
            "enumType": value.enum_type.into_iter().map(enum_json).collect::<Vec<_>>()
        })
    }
    fn field_json(field: FieldDescriptorProto) -> Value {
        let kind = field.r#type.unwrap_or(Type::Int32 as i32);
        let label = field
            .label
            .unwrap_or(prost_types::field_descriptor_proto::Label::Optional as i32);
        let packed = field.options.and_then(|options| options.packed);
        serde_json::json!({
            "name": field.name.unwrap_or_default(),
            "number": field.number.unwrap_or_default(),
            "type": kind,
            "label": label,
            "oneofIndex": field.oneof_index,
            "packed": packed
        })
    }
    fn file_json(file: FileDescriptorProto) -> Value {
        serde_json::json!({
            "package": file.package.unwrap_or_default(),
            "messageType": file.message_type.into_iter().map(message_json).collect::<Vec<_>>(),
            "enumType": file.enum_type.into_iter().map(enum_json).collect::<Vec<_>>()
        })
    }
    serde_json::json!({
        "file": set.file.into_iter().map(file_json).collect::<Vec<_>>()
    })
}

fn check_depth(v: &Value, depth: usize) -> Result<(), AuditError> {
    if depth > MAX_NESTING {
        return Err(err(format!(
            "resource limit: JSON nesting exceeds {MAX_NESTING}"
        )));
    }
    match v {
        Value::Array(a) => {
            for x in a {
                check_depth(x, depth + 1)?;
            }
        }
        Value::Object(o) => {
            for x in o.values() {
                check_depth(x, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}
fn bump(n: &mut usize) -> Result<(), AuditError> {
    *n = n
        .checked_add(1)
        .ok_or_else(|| err("resource limit: declaration counter overflow"))?;
    if *n > MAX_DECLARATIONS {
        Err(err(format!(
            "resource limit: declarations exceed {MAX_DECLARATIONS}"
        )))
    } else {
        Ok(())
    }
}
fn strv<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}
fn arr_any<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Vec<Value>> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_array))
}
fn intv(v: &Value, key: &str) -> Result<i32, AuditError> {
    v.get(key)
        .and_then(Value::as_i64)
        .and_then(|x| i32::try_from(x).ok())
        .ok_or_else(|| {
            err(format!(
                "parse error: {key} must be a signed 32-bit integer"
            ))
        })
}

fn parse_file_scope(
    v: &Value,
    prefix: &str,
    out: &mut Descriptor,
    count: &mut usize,
) -> Result<(), AuditError> {
    parse_declarations(
        arr_any(v, &["messageType", "message_type"]),
        arr_any(v, &["enumType", "enum_type"]),
        prefix,
        out,
        count,
        true,
    )
}
fn parse_normalized_scope(
    v: &Value,
    prefix: &str,
    out: &mut Descriptor,
    count: &mut usize,
) -> Result<(), AuditError> {
    parse_declarations(
        v.get("messages").and_then(Value::as_array),
        v.get("enums").and_then(Value::as_array),
        prefix,
        out,
        count,
        false,
    )
}
fn parse_declarations(
    messages: Option<&Vec<Value>>,
    enums: Option<&Vec<Value>>,
    prefix: &str,
    out: &mut Descriptor,
    count: &mut usize,
    proto: bool,
) -> Result<(), AuditError> {
    if let Some(ms) = messages {
        for m in ms {
            bump(count)?;
            let raw_name = strv(m, "name");
            if raw_name.is_empty() {
                return Err(err("parse error: message name is missing"));
            }
            let name = qualify(prefix, raw_name);
            let mut fields = BTreeMap::new();
            let mut reserved_ranges = Vec::new();
            let oneof_names: Vec<&str> = if proto {
                m.get("oneofDecl")
                    .or_else(|| m.get("oneof_decl"))
                    .and_then(Value::as_array)
                    .map(|declarations| {
                        declarations
                            .iter()
                            .map(|declaration| strv(declaration, "name"))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if let Some(ranges) = m
                .get(if proto {
                    "reservedRange"
                } else {
                    "reserved_ranges"
                })
                .and_then(Value::as_array)
            {
                for range in ranges {
                    bump(count)?;
                    let start = intv(range, "start")?;
                    let end = intv(range, "end")?;
                    if start < 1 || end <= start || end > 536_870_912 {
                        return Err(err(format!(
                            "parse error: invalid reserved range in {name}"
                        )));
                    }
                    reserved_ranges.push(ReservedRange { start, end });
                }
            }
            if let Some(fs) = m
                .get(if proto { "field" } else { "fields" })
                .and_then(Value::as_array)
            {
                for f in fs {
                    bump(count)?;
                    let fname = strv(f, "name");
                    if fname.is_empty() {
                        return Err(err(format!("parse error: field name missing in {name}")));
                    }
                    let number = intv(f, "number")?;
                    if !(1..=536_870_911).contains(&number) || (19_000..=19_999).contains(&number) {
                        return Err(err(format!(
                            "parse error: invalid protobuf field number {number} in {name}.{fname}"
                        )));
                    }
                    let kind = if proto {
                        proto_kind(
                            f.get("type")
                                .and_then(Value::as_i64)
                                .or_else(|| {
                                    f.get("type")
                                        .and_then(Value::as_str)
                                        .and_then(proto_kind_name)
                                })
                                .unwrap_or(0),
                        )
                    } else {
                        strv(f, "wire_type").to_owned()
                    };
                    if kind.is_empty() || (!proto && !valid_normalized_kind(&kind)) {
                        return Err(err(format!(
                            "parse error: unsupported field type in {name}.{fname}"
                        )));
                    }
                    let cardinality = if proto {
                        let label = f
                            .get("label")
                            .and_then(Value::as_i64)
                            .or_else(|| {
                                f.get("label")
                                    .and_then(Value::as_str)
                                    .and_then(proto_label_name)
                            })
                            .unwrap_or(1);
                        match label {
                            1 => "optional",
                            2 => "required",
                            3 => "repeated",
                            _ => return Err(err("parse error: invalid field label")),
                        }
                        .to_owned()
                    } else {
                        let x = strv(f, "cardinality");
                        if !["singular", "optional", "required", "repeated"].contains(&x) {
                            return Err(err(format!(
                                "parse error: invalid cardinality in {name}.{fname}"
                            )));
                        }
                        if x == "singular" {
                            "optional".to_owned()
                        } else {
                            x.to_owned()
                        }
                    };
                    let oneof = if proto {
                        let index = f
                            .get("oneofIndex")
                            .or_else(|| f.get("oneof_index"))
                            .and_then(Value::as_i64);
                        match index {
                            Some(index) => {
                                let slot = usize::try_from(index).map_err(|_| {
                                    err(format!(
                                        "parse error: invalid oneof index {index} in {name}.{fname}"
                                    ))
                                })?;
                                let declared = oneof_names.get(slot).ok_or_else(|| {
                                    err(format!(
                                        "parse error: oneof index {index} is out of range in {name}.{fname}"
                                    ))
                                })?;
                                Some(if declared.is_empty() {
                                    format!("oneof#{index}")
                                } else {
                                    (*declared).to_owned()
                                })
                            }
                            None => None,
                        }
                    } else {
                        f.get("oneof").and_then(Value::as_str).map(str::to_owned)
                    };
                    let packed = f
                        .get("options")
                        .and_then(|v| v.get("packed"))
                        .and_then(Value::as_bool)
                        .or_else(|| f.get("packed").and_then(Value::as_bool));
                    let fld = Field {
                        name: fname.into(),
                        number,
                        kind,
                        cardinality,
                        oneof,
                        packed,
                    };
                    if reserved_ranges
                        .iter()
                        .any(|r| number >= r.start && number < r.end)
                    {
                        return Err(err(format!(
                            "parse error: field {number} in {name} is also reserved"
                        )));
                    }
                    if fields.insert(number, fld).is_some() {
                        return Err(err(format!(
                            "parse error: duplicate field number {number} in {name}"
                        )));
                    }
                }
            }
            if out
                .messages
                .insert(
                    name.clone(),
                    Message {
                        name: name.clone(),
                        fields,
                        reserved_ranges,
                    },
                )
                .is_some()
            {
                return Err(err(format!("parse error: duplicate message {name}")));
            }
            parse_nested(m, &name, out, count, proto)?;
        }
    }
    if let Some(es) = enums {
        for e in es {
            bump(count)?;
            let raw = strv(e, "name");
            if raw.is_empty() {
                return Err(err("parse error: enum name is missing"));
            }
            let name = qualify(prefix, raw);
            let mut values = BTreeMap::new();
            let list = e
                .get(if proto { "value" } else { "values" })
                .and_then(Value::as_array);
            if let Some(vs) = list {
                for val in vs {
                    bump(count)?;
                    let vn = strv(val, "name");
                    let number = intv(val, "number")?;
                    if vn.is_empty() {
                        return Err(err(format!(
                            "parse error: enum value name missing in {name}"
                        )));
                    }
                    if values.insert(vn.into(), number).is_some() {
                        return Err(err(format!(
                            "parse error: duplicate enum value name in {name}"
                        )));
                    }
                }
            } else if !proto {
                if let Some(map) = e.get("values").and_then(Value::as_object) {
                    for (vn, n) in map {
                        let number =
                            n.as_i64()
                                .and_then(|x| i32::try_from(x).ok())
                                .ok_or_else(|| {
                                    err(format!("parse error: invalid enum value in {name}"))
                                })?;
                        values.insert(vn.clone(), number);
                    }
                }
            }
            if out
                .enums
                .insert(
                    name.clone(),
                    Enum {
                        name: name.clone(),
                        values,
                    },
                )
                .is_some()
            {
                return Err(err(format!("parse error: duplicate enum {name}")));
            }
        }
    }
    Ok(())
}
fn parse_nested(
    m: &Value,
    name: &str,
    out: &mut Descriptor,
    count: &mut usize,
    proto: bool,
) -> Result<(), AuditError> {
    let msg_key = if proto {
        "nestedType"
    } else {
        "nested_messages"
    };
    let enum_key = if proto { "enumType" } else { "nested_enums" };
    let empty = Value::Null;
    let mut wrapper = serde_json::Map::new();
    wrapper.insert(
        if proto { "message_type" } else { "messages" }.into(),
        m.get(msg_key).cloned().unwrap_or_else(|| empty.clone()),
    );
    wrapper.insert(
        if proto { "enum_type" } else { "enums" }.into(),
        m.get(enum_key).cloned().unwrap_or(empty),
    );
    let v = Value::Object(wrapper);
    parse_declarations(
        v.get(if proto { "message_type" } else { "messages" })
            .and_then(Value::as_array),
        v.get(if proto { "enum_type" } else { "enums" })
            .and_then(Value::as_array),
        &format!("{name}."),
        out,
        count,
        proto,
    )
}
fn qualify(prefix: &str, name: &str) -> String {
    if name.starts_with('.') {
        name.trim_start_matches('.').into()
    } else {
        format!("{prefix}{name}")
    }
}
fn proto_kind(n: i64) -> String {
    match n {
        1 => "double",
        2 => "float",
        3 => "int64",
        4 => "uint64",
        5 => "int32",
        6 => "fixed64",
        7 => "fixed32",
        8 => "bool",
        9 => "string",
        10 => "group",
        11 => "message",
        12 => "bytes",
        13 => "uint32",
        14 => "enum",
        15 => "sfixed32",
        16 => "sfixed64",
        17 => "sint32",
        18 => "sint64",
        _ => "",
    }
    .into()
}
fn proto_kind_name(s: &str) -> Option<i64> {
    Some(match s {
        "TYPE_DOUBLE" => 1,
        "TYPE_FLOAT" => 2,
        "TYPE_INT64" => 3,
        "TYPE_UINT64" => 4,
        "TYPE_INT32" => 5,
        "TYPE_FIXED64" => 6,
        "TYPE_FIXED32" => 7,
        "TYPE_BOOL" => 8,
        "TYPE_STRING" => 9,
        "TYPE_GROUP" => 10,
        "TYPE_MESSAGE" => 11,
        "TYPE_BYTES" => 12,
        "TYPE_UINT32" => 13,
        "TYPE_ENUM" => 14,
        "TYPE_SFIXED32" => 15,
        "TYPE_SFIXED64" => 16,
        "TYPE_SINT32" => 17,
        "TYPE_SINT64" => 18,
        _ => return None,
    })
}
fn valid_normalized_kind(kind: &str) -> bool {
    matches!(
        kind,
        "double"
            | "float"
            | "int64"
            | "uint64"
            | "int32"
            | "fixed64"
            | "fixed32"
            | "bool"
            | "string"
            | "group"
            | "message"
            | "bytes"
            | "uint32"
            | "enum"
            | "sfixed32"
            | "sfixed64"
            | "sint32"
            | "sint64"
            | "varint"
            | "length_delimited"
    )
}
fn proto_label_name(s: &str) -> Option<i64> {
    Some(match s {
        "LABEL_OPTIONAL" => 1,
        "LABEL_REQUIRED" => 2,
        "LABEL_REPEATED" => 3,
        _ => return None,
    })
}

fn ctx(f: &Field) -> FieldContext {
    FieldContext {
        name: f.name.clone(),
        number: f.number,
        kind: f.kind.clone(),
        cardinality: f.cardinality.clone(),
        oneof: f.oneof.clone(),
        packed: f.packed,
    }
}
fn finding(
    out: &mut Vec<Finding>,
    code: &str,
    severity: &str,
    path: String,
    message: String,
    old: Option<&Field>,
    new: Option<&Field>,
) {
    out.push(Finding {
        code: code.into(),
        severity: severity.into(),
        path,
        message,
        old: old.map(ctx),
        new: new.map(ctx),
    });
}
pub fn analyze(old: &Descriptor, new: &Descriptor) -> Vec<Finding> {
    let mut out = Vec::new();
    for (mn, om) in &old.messages {
        if let Some(nm) = new.messages.get(mn) {
            let mut old_names = BTreeMap::new();
            for f in om.fields.values() {
                old_names.insert(f.name.as_str(), f);
            }
            for (num, of) in &om.fields {
                if let Some(nf) = nm.fields.get(num) {
                    let path = format!("message.{mn}.field.{num}");
                    if of.name != nf.name {
                        finding(&mut out,"field_number_reused","breaking",path.clone(),format!("field number {num} changed name from '{}' to '{}'; old data will be interpreted as the new field",of.name,nf.name),Some(of),Some(nf));
                    }
                    if wire_family(&of.kind) != wire_family(&nf.kind) {
                        finding(
                            &mut out,
                            "wire_type_changed",
                            "breaking",
                            path.clone(),
                            format!("wire type changed from {} to {}", of.kind, nf.kind),
                            Some(of),
                            Some(nf),
                        );
                    } else if of.kind != nf.kind {
                        finding(
                            &mut out,
                            "field_type_changed",
                            "breaking",
                            path.clone(),
                            format!("field type changed from {} to {}; encoded values may be reinterpreted", of.kind, nf.kind),
                            Some(of),
                            Some(nf),
                        );
                    }
                    if of.cardinality != nf.cardinality {
                        let required = of.cardinality == "required" || nf.cardinality == "required";
                        finding(
                            &mut out,
                            if of.cardinality == "repeated" || nf.cardinality == "repeated" {
                                "repeatedness_changed"
                            } else {
                                "requiredness_changed"
                            },
                            if required
                                || of.cardinality == "repeated"
                                || nf.cardinality == "repeated"
                            {
                                "breaking"
                            } else {
                                "warning"
                            },
                            path.clone(),
                            format!(
                                "cardinality changed from {} to {}",
                                of.cardinality, nf.cardinality
                            ),
                            Some(of),
                            Some(nf),
                        );
                    }
                    if of.packed != nf.packed
                        && (of.cardinality == "repeated" || nf.cardinality == "repeated")
                    {
                        finding(&mut out, "packing_changed", "warning", path.clone(), format!("packed encoding changed from {:?} to {:?}; parsers should accept both encodings", of.packed, nf.packed), Some(of), Some(nf));
                    }
                    if of.oneof != nf.oneof {
                        finding(
                            &mut out,
                            "oneof_changed",
                            "warning",
                            path,
                            format!(
                                "oneof membership changed from {:?} to {:?}",
                                of.oneof, nf.oneof
                            ),
                            Some(of),
                            Some(nf),
                        );
                    }
                } else {
                    let is_reserved = nm
                        .reserved_ranges
                        .iter()
                        .any(|r| *num >= r.start && *num < r.end);
                    finding(
                        &mut out,
                        if is_reserved {
                            "field_removed_reserved"
                        } else {
                            "field_removed"
                        },
                        "breaking",
                        format!("message.{mn}.field.{num}"),
                        if is_reserved {
                            format!(
                                "field '{}' was removed and its number is now reserved",
                                of.name
                            )
                        } else {
                            format!(
                                "field '{}' was removed; reserve number {num} and its name",
                                of.name
                            )
                        },
                        Some(of),
                        None,
                    );
                }
            }
            for (num, nf) in &nm.fields {
                if !om.fields.contains_key(num) {
                    if let Some(of) = old_names.get(nf.name.as_str()) {
                        finding(&mut out,"field_number_reused","breaking",format!("message.{mn}.field.{num}"),format!("field '{}' moved from number {} to {num}; old number should be reserved",nf.name,of.number),Some(of),Some(nf));
                    } else if om
                        .reserved_ranges
                        .iter()
                        .any(|range| *num >= range.start && *num < range.end)
                    {
                        finding(
                            &mut out,
                            "reserved_field_reused",
                            "breaking",
                            format!("message.{mn}.field.{num}"),
                            format!(
                                "field '{}' reuses a number reserved by the previous schema",
                                nf.name
                            ),
                            None,
                            Some(nf),
                        );
                    } else if nf.cardinality == "required" {
                        finding(&mut out,"required_field_added","breaking",format!("message.{mn}.field.{num}"),"adding a required field prevents old writers from producing valid messages".into(),None,Some(nf));
                    } else {
                        finding(
                            &mut out,
                            "field_added",
                            "compatible",
                            format!("message.{mn}.field.{num}"),
                            format!("field '{}' was added with an unused number", nf.name),
                            None,
                            Some(nf),
                        );
                    }
                }
            }
        } else {
            out.push(Finding {
                code: "message_removed".into(),
                severity: "breaking".into(),
                path: format!("message.{mn}"),
                message: "message was removed".into(),
                old: None,
                new: None,
            });
        }
    }
    for mn in new.messages.keys() {
        if !old.messages.contains_key(mn) {
            out.push(Finding {
                code: "message_added".into(),
                severity: "compatible".into(),
                path: format!("message.{mn}"),
                message: "message was added".into(),
                old: None,
                new: None,
            });
        }
    }
    for (en, oe) in &old.enums {
        if let Some(ne) = new.enums.get(en) {
            let reverse: BTreeMap<i32, &str> =
                oe.values.iter().map(|(k, v)| (*v, k.as_str())).collect();
            for (name, num) in &ne.values {
                if let Some(old_name) = reverse.get(num) {
                    if *old_name != name {
                        out.push(Finding {
                            code: "enum_number_reused".into(),
                            severity: "breaking".into(),
                            path: format!("enum.{en}.value.{num}"),
                            message: format!(
                                "enum number {num} was reused from '{old_name}' by '{name}'"
                            ),
                            old: None,
                            new: None,
                        });
                    }
                }
            }
            for (name, num) in &oe.values {
                if !ne.values.contains_key(name) {
                    out.push(Finding {
                        code: "enum_value_removed".into(),
                        severity: "breaking".into(),
                        path: format!("enum.{en}.value.{name}"),
                        message: format!(
                            "enum value '{name}' ({num}) was removed; reserve its name and number"
                        ),
                        old: None,
                        new: None,
                    });
                } else if ne.values[name] != *num {
                    out.push(Finding {
                        code: "enum_number_changed".into(),
                        severity: "breaking".into(),
                        path: format!("enum.{en}.value.{name}"),
                        message: format!(
                            "enum value '{name}' changed number from {num} to {}",
                            ne.values[name]
                        ),
                        old: None,
                        new: None,
                    });
                }
            }
        } else {
            out.push(Finding {
                code: "enum_removed".into(),
                severity: "breaking".into(),
                path: format!("enum.{en}"),
                message: "enum was removed".into(),
                old: None,
                new: None,
            });
        }
    }
    for en in new.enums.keys() {
        if !old.enums.contains_key(en) {
            out.push(Finding {
                code: "enum_added".into(),
                severity: "compatible".into(),
                path: format!("enum.{en}"),
                message: "enum was added".into(),
                old: None,
                new: None,
            });
        }
    }
    out.sort_by(|a, b| (&a.path, &a.code, &a.severity).cmp(&(&b.path, &b.code, &b.severity)));
    out
}
fn wire_family(kind: &str) -> u8 {
    match kind {
        "double" | "fixed64" | "sfixed64" => 1,
        "string" | "bytes" | "message" | "length_delimited" => 2,
        "group" => 3,
        "float" | "fixed32" | "sfixed32" => 5,
        "varint" | "int32" | "int64" | "uint32" | "uint64" | "sint32" | "sint64" | "bool"
        | "enum" => 0,
        _ => 255,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(s: &str) -> Descriptor {
        parse_descriptor(s.as_bytes()).unwrap()
    }
    #[test]
    fn additions_are_compatible_and_removals_are_breaking() {
        let old = parse(
            r#"{"package":"p","messages":[{"name":"M","fields":[{"name":"x","number":1,"wire_type":"varint","cardinality":"singular"}]}]}"#,
        );
        let add = parse(
            r#"{"package":"p","messages":[{"name":"M","fields":[{"name":"x","number":1,"wire_type":"varint","cardinality":"singular"},{"name":"y","number":2,"wire_type":"varint","cardinality":"optional"}]}]}"#,
        );
        assert_eq!(
            analyze(&old, &add)
                .iter()
                .map(|x| x.severity.as_str())
                .collect::<Vec<_>>(),
            vec!["compatible"]
        );
        let removed = parse(r#"{"package":"p","messages":[{"name":"M","fields":[]}] }"#);
        assert_eq!(analyze(&old, &removed)[0].code, "field_removed");
    }
    #[test]
    fn reused_tag_wire_requiredness_and_enum_number_are_reported_with_context() {
        let old = parse(
            r#"{"package":"p","messages":[{"name":"M","fields":[{"name":"old","number":7,"wire_type":"varint","cardinality":"singular"}]}],"enums":[{"name":"E","values":[{"name":"A","number":1}]}]}"#,
        );
        let new = parse(
            r#"{"package":"p","messages":[{"name":"M","fields":[{"name":"new","number":7,"wire_type":"length_delimited","cardinality":"required"}]}],"enums":[{"name":"E","values":[{"name":"B","number":1}]}]}"#,
        );
        let f = analyze(&old, &new);
        let codes: std::collections::BTreeSet<_> = f.iter().map(|x| x.code.as_str()).collect();
        assert!(
            codes.contains("field_number_reused")
                && codes.contains("wire_type_changed")
                && codes.contains("requiredness_changed")
                && codes.contains("enum_number_reused")
        );
        let reuse = f.iter().find(|x| x.code == "field_number_reused").unwrap();
        assert_eq!(reuse.path, "message.p.M.field.7");
        assert_eq!(reuse.old.as_ref().unwrap().name, "old");
        assert_eq!(reuse.new.as_ref().unwrap().number, 7);
    }

    #[test]
    fn report_has_stable_directional_status_and_repeatedness_hazards() {
        let old = parse(
            r#"{"package":"p","messages":[{"name":"M","fields":[{"name":"x","number":1,"wire_type":"varint","cardinality":"singular"}]}]}"#,
        );
        let new = parse(
            r#"{"package":"p","messages":[{"name":"M","fields":[{"name":"x","number":1,"wire_type":"varint","cardinality":"repeated"}]}]}"#,
        );
        let result = report(&old, &new);
        assert_eq!(result.old_to_new.status, "breaking");
        assert_eq!(result.old_to_new.findings[0].code, "repeatedness_changed");
        assert_eq!(result.new_to_old.direction, "new_to_old");
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.find("old_to_new").unwrap() < json.find("new_to_old").unwrap());
    }

    #[test]
    fn enum_addition_is_safe_but_removal_and_number_reuse_are_breaking() {
        let old = parse(
            r#"{"package":"p","enums":[{"name":"E","values":[{"name":"ZERO","number":0}]}]}"#,
        );
        let added = parse(
            r#"{"package":"p","enums":[{"name":"E","values":[{"name":"ZERO","number":0},{"name":"ONE","number":1}]}]}"#,
        );
        assert_eq!(report(&old, &added).old_to_new.status, "compatible");
        assert_eq!(report(&old, &added).new_to_old.status, "breaking");
        let reused = parse(
            r#"{"package":"p","enums":[{"name":"E","values":[{"name":"ZERO_RENAMED","number":0}]}]}"#,
        );
        assert!(analyze(&old, &reused)
            .iter()
            .any(|finding| finding.code == "enum_number_reused"));
    }

    #[test]
    fn declaration_additions_and_removals_are_reported_per_direction() {
        let empty = parse(r#"{"messages":[],"enums":[]}"#);
        let added =
            parse(r#"{"messages":[{"name":"M","fields":[]}],"enums":[{"name":"E","values":[]}] }"#);
        let result = report(&empty, &added);
        assert_eq!(result.old_to_new.status, "compatible");
        assert!(result
            .old_to_new
            .findings
            .iter()
            .any(|f| f.code == "message_added"));
        assert!(result
            .old_to_new
            .findings
            .iter()
            .any(|f| f.code == "enum_added"));
        assert_eq!(result.new_to_old.status, "breaking");
        assert!(result
            .new_to_old
            .findings
            .iter()
            .any(|f| f.code == "message_removed"));
        assert!(result
            .new_to_old
            .findings
            .iter()
            .any(|f| f.code == "enum_removed"));
    }

    #[test]
    fn descriptor_rejects_duplicate_enum_names() {
        let invalid = r#"{"enums":[{"name":"E","values":[{"name":"A","number":0},{"name":"A","number":1}]}]}"#;
        assert!(parse_descriptor(invalid.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("duplicate enum value name"));
    }

    #[test]
    fn parses_protoc_json_and_binary_descriptor_sets() {
        let d = parse(
            r#"{"file":[{"package":"p","messageType":[{"name":"M","field":[{"name":"x","number":1,"label":1,"type":5}]}]}]}"#,
        );
        assert_eq!(d.messages["p.M"].fields[&1].kind, "int32");
        let binary = prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                package: Some("p".into()),
                message_type: vec![prost_types::DescriptorProto {
                    name: Some("M".into()),
                    field: vec![prost_types::FieldDescriptorProto {
                        name: Some("x".into()),
                        number: Some(1),
                        label: Some(prost_types::field_descriptor_proto::Label::Optional as i32),
                        r#type: Some(prost_types::field_descriptor_proto::Type::Int32 as i32),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }
        .encode_to_vec();
        let parsed = parse_descriptor(&binary).unwrap();
        assert_eq!(parsed.messages["p.M"].fields[&1].kind, "int32");
        assert!(parse_descriptor(&[0xff]).is_err());
    }

    #[test]
    fn reserved_ranges_are_parsed_and_removed_fields_report_reservation() {
        let old = parse(
            r#"{"messages":[{"name":"M","fields":[{"name":"x","number":4,"wire_type":"varint","cardinality":"optional"}]}]}"#,
        );
        let new = parse(
            r#"{"messages":[{"name":"M","fields":[],"reserved_ranges":[{"start":4,"end":5}]}]}"#,
        );
        let findings = analyze(&old, &new);
        assert!(findings.iter().any(|f| f.code == "field_removed_reserved"));
    }

    #[test]
    fn schema_wire_audit_counts_usage_and_reports_unknown_and_mismatch() {
        let descriptor = parse(
            r#"{"messages":[{"name":"M","fields":[{"name":"id","number":1,"wire_type":"varint","cardinality":"optional"},{"name":"label","number":2,"wire_type":"length_delimited","cardinality":"optional"}]}]}"#,
        );
        let wire = crate::inspect(
            &[8, 1, 17, 1, 2, 3, 4, 5, 6, 7, 8, 24, 9],
            crate::Limits::default(),
        )
        .unwrap();
        let result = audit_wire(&descriptor, "M", &wire.fields).unwrap();
        assert_eq!(result.fields[0].occurrences, 1);
        assert_eq!(result.unknown_field_occurrences, 1);
        assert_eq!(
            result
                .findings
                .iter()
                .filter(|f| f.code == "wire_type_mismatch")
                .count(),
            1
        );
        assert!(result.findings.iter().any(|f| f.code == "unknown_field"));
    }

    #[test]
    fn repeated_packable_fixed_fields_accept_packed_wire_values() {
        let descriptor = parse(
            r#"{"messages":[{"name":"M","fields":[{"name":"f32","number":1,"wire_type":"fixed32","cardinality":"repeated"},{"name":"f64","number":2,"wire_type":"double","cardinality":"repeated"},{"name":"text","number":3,"wire_type":"string","cardinality":"repeated"}]}]}"#,
        );
        let wire = crate::inspect(
            &[10, 4, 1, 2, 3, 4, 18, 8, 1, 2, 3, 4, 5, 6, 7, 8, 24, 1],
            crate::Limits::default(),
        )
        .unwrap();
        let audit = audit_wire(&descriptor, "M", &wire.fields).unwrap();
        assert_eq!(audit.findings.len(), 1);
        assert_eq!(audit.findings[0].field_number, 3);
    }

    #[test]
    fn reserved_field_reuse_and_unknown_normalized_types_are_rejected() {
        let reserved = parse(
            r#"{"messages":[{"name":"M","fields":[],"reserved_ranges":[{"start":4,"end":5}]}]}"#,
        );
        let reuse = parse(
            r#"{"messages":[{"name":"M","fields":[{"name":"x","number":4,"wire_type":"varint","cardinality":"optional"}]}]}"#,
        );
        assert!(analyze(&reserved, &reuse)
            .iter()
            .any(|finding| finding.code == "reserved_field_reused"));

        let invalid = r#"{"messages":[{"name":"M","fields":[{"name":"x","number":1,"wire_type":"not_a_type","cardinality":"optional"}]}]}"#;
        assert!(parse_descriptor(invalid.as_bytes()).is_err());
    }

    #[test]
    fn binary_descriptor_preserves_packed_and_oneof_names() {
        let descriptor = prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                package: Some("p".into()),
                message_type: vec![prost_types::DescriptorProto {
                    name: Some("M".into()),
                    oneof_decl: vec![prost_types::OneofDescriptorProto {
                        name: Some("choice".into()),
                        ..Default::default()
                    }],
                    field: vec![
                        prost_types::FieldDescriptorProto {
                            name: Some("values".into()),
                            number: Some(1),
                            label: Some(
                                prost_types::field_descriptor_proto::Label::Repeated as i32,
                            ),
                            r#type: Some(prost_types::field_descriptor_proto::Type::Fixed32 as i32),
                            options: Some(prost_types::FieldOptions {
                                packed: Some(false),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                        prost_types::FieldDescriptorProto {
                            name: Some("selected".into()),
                            number: Some(2),
                            label: Some(
                                prost_types::field_descriptor_proto::Label::Optional as i32,
                            ),
                            r#type: Some(prost_types::field_descriptor_proto::Type::Int32 as i32),
                            oneof_index: Some(0),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }
        .encode_to_vec();
        let parsed = parse_descriptor(&descriptor).unwrap();
        let field = &parsed.messages["p.M"].fields[&1];
        assert_eq!(field.packed, Some(false));
        let selected = &parsed.messages["p.M"].fields[&2];
        assert_eq!(selected.oneof.as_deref(), Some("choice"));
    }

    #[test]
    fn oneof_declaration_reordering_does_not_change_membership() {
        let old = parse(
            r#"{"file":[{"package":"p","messageType":[{"name":"M","oneofDecl":[{"name":"first"},{"name":"second"}],"field":[{"name":"x","number":1,"type":5,"label":1,"oneofIndex":0}]}]}]}"#,
        );
        let new = parse(
            r#"{"file":[{"package":"p","messageType":[{"name":"M","oneofDecl":[{"name":"new"},{"name":"first"},{"name":"second"}],"field":[{"name":"x","number":1,"type":5,"label":1,"oneofIndex":1}]}]}]}"#,
        );
        assert!(!analyze(&old, &new)
            .iter()
            .any(|finding| finding.code == "oneof_changed"));
    }
}
