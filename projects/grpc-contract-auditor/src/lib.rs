use prost::Message as ProstMessage;
use prost_types::{field_descriptor_proto::Type, DescriptorProto, FileDescriptorSet};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_FILES: usize = 10_000;
pub const MAX_SYMBOLS: usize = 100_000;
pub const MAX_NESTING: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub code: String,
    pub severity: Severity,
    pub symbol: String,
    pub message: String,
    pub remediation: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub compatible: bool,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub breaking: Severity,
    pub behavioral: Severity,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            breaking: Severity::Error,
            behavioral: Severity::Warning,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: String,
    number: i32,
    kind: i32,
    type_name: String,
    label: i32,
}

#[derive(Debug, Clone)]
struct Method {
    input: String,
    output: String,
    client_streaming: bool,
    server_streaming: bool,
}

#[derive(Debug, Default)]
struct Index {
    messages: BTreeMap<String, BTreeMap<i32, Field>>,
    enums: BTreeMap<String, BTreeMap<String, i32>>,
    services: BTreeMap<String, BTreeMap<String, Method>>,
    files: BTreeMap<String, String>,
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

fn index_message(
    index: &mut Index,
    name: String,
    descriptor: &DescriptorProto,
    count: &mut usize,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_NESTING {
        return Err(format!("descriptor nesting exceeds {MAX_NESTING} levels"));
    }
    *count += 1;
    if *count > MAX_SYMBOLS {
        return Err("descriptor set exceeds symbol limit".into());
    }
    let mut fields = BTreeMap::new();
    for field in &descriptor.field {
        let number = field
            .number
            .ok_or_else(|| format!("field in {name} has no number"))?;
        if fields
            .insert(
                number,
                Field {
                    name: field.name.clone().unwrap_or_default(),
                    number,
                    kind: field.r#type.unwrap_or_default(),
                    type_name: field.type_name.clone().unwrap_or_default(),
                    label: field.label.unwrap_or_default(),
                },
            )
            .is_some()
        {
            return Err(format!("duplicate field number {number} in {name}"));
        }
    }
    index.messages.insert(name.clone(), fields);
    for nested in &descriptor.nested_type {
        index_message(
            index,
            qualify(&name, nested.name.as_deref().unwrap_or("")),
            nested,
            count,
            depth + 1,
        )?;
    }
    for en in &descriptor.enum_type {
        *count += 1;
        if *count > MAX_SYMBOLS {
            return Err("descriptor set exceeds symbol limit".into());
        }
        let mut values = BTreeMap::new();
        for value in &en.value {
            if let (Some(n), Some(v)) = (&value.name, value.number) {
                values.insert(n.clone(), v);
            }
        }
        index
            .enums
            .insert(qualify(&name, en.name.as_deref().unwrap_or("")), values);
    }
    Ok(())
}

pub fn load(bytes: &[u8]) -> Result<FileDescriptorSet, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "descriptor input exceeds {MAX_INPUT_BYTES} byte limit"
        ));
    }
    FileDescriptorSet::decode(bytes)
        .map_err(|e| format!("invalid or truncated descriptor set: {e}"))
}

fn build_index(set: &FileDescriptorSet) -> Result<Index, String> {
    if set.file.len() > MAX_FILES {
        return Err(format!("descriptor set exceeds {MAX_FILES} file limit"));
    }
    let mut index = Index::default();
    let mut count = 0;
    for file in &set.file {
        let path = file.name.clone().unwrap_or_default();
        let package = file.package.clone().unwrap_or_default();
        index.files.insert(path, package.clone());
        for message in &file.message_type {
            index_message(
                &mut index,
                qualify(&package, message.name.as_deref().unwrap_or("")),
                message,
                &mut count,
                0,
            )?;
        }
        for en in &file.enum_type {
            count += 1;
            if count > MAX_SYMBOLS {
                return Err("descriptor set exceeds symbol limit".into());
            }
            let mut values = BTreeMap::new();
            for value in &en.value {
                if let (Some(n), Some(v)) = (&value.name, value.number) {
                    values.insert(n.clone(), v);
                }
            }
            index
                .enums
                .insert(qualify(&package, en.name.as_deref().unwrap_or("")), values);
        }
        for service in &file.service {
            count += 1;
            if count > MAX_SYMBOLS {
                return Err("descriptor set exceeds symbol limit".into());
            }
            let service_name = qualify(&package, service.name.as_deref().unwrap_or(""));
            let mut methods = BTreeMap::new();
            for method in &service.method {
                count += 1;
                if count > MAX_SYMBOLS {
                    return Err("descriptor set exceeds symbol limit".into());
                }
                methods.insert(
                    method.name.clone().unwrap_or_default(),
                    Method {
                        input: method.input_type.clone().unwrap_or_default(),
                        output: method.output_type.clone().unwrap_or_default(),
                        client_streaming: method.client_streaming.unwrap_or(false),
                        server_streaming: method.server_streaming.unwrap_or(false),
                    },
                );
            }
            index.services.insert(service_name, methods);
        }
    }
    Ok(index)
}

fn wire_class(kind: i32) -> Option<u8> {
    use Type::*;
    match Type::try_from(kind).ok()? {
        Double | Fixed64 | Sfixed64 => Some(1),
        Float | Fixed32 | Sfixed32 => Some(5),
        String | Bytes | Message | Group => Some(2),
        Int64 | Uint64 | Int32 | Bool | Uint32 | Enum | Sint32 | Sint64 => Some(0),
    }
}

fn finding(
    out: &mut Vec<Finding>,
    code: &str,
    severity: Severity,
    symbol: String,
    message: String,
    remediation: &str,
) {
    out.push(Finding {
        code: code.into(),
        severity,
        symbol,
        message,
        remediation: remediation.into(),
    });
}

pub fn compare(
    old: &FileDescriptorSet,
    new: &FileDescriptorSet,
    policy: Policy,
) -> Result<Report, String> {
    let old = build_index(old)?;
    let new = build_index(new)?;
    let mut findings = Vec::new();
    for (name, old_fields) in &old.messages {
        if let Some(new_fields) = new.messages.get(name) {
            for (number, field) in old_fields {
                if let Some(candidate) = new_fields.get(number) {
                    if wire_class(field.kind) != wire_class(candidate.kind) {
                        finding(&mut findings, "FIELD_WIRE_TYPE_CHANGED", policy.breaking, format!("{name}.{}#{number}", field.name), format!("field type changed from descriptor type {} to {}", field.kind, candidate.kind), "Keep the existing wire type and add a new field number for the new representation.");
                    } else if field.kind != candidate.kind || field.type_name != candidate.type_name
                    {
                        finding(&mut findings, "FIELD_TYPE_CHANGED", policy.behavioral, format!("{name}.{}#{number}", field.name), "field type changed within the same wire class".into(), "Review value interpretation and use a new field number if semantics differ.");
                    }
                    if field.name != candidate.name {
                        finding(&mut findings, "FIELD_RENAMED", policy.behavioral, format!("{name}#{number}"), format!("field name changed from '{}' to '{}'", field.name, candidate.name), "Preserve the source-level field name or coordinate generated API migrations with all consumers.");
                    }
                    if field.label != candidate.label {
                        finding(&mut findings, "FIELD_CARDINALITY_CHANGED", policy.behavioral, format!("{name}.{}#{number}", field.name), "field cardinality changed".into(), "Preserve the original cardinality or document and test the changed read/write behavior.");
                    }
                } else if new_fields
                    .values()
                    .any(|candidate| candidate.name == field.name)
                {
                    let candidate = new_fields
                        .values()
                        .find(|candidate| candidate.name == field.name)
                        .expect("checked above");
                    finding(&mut findings, "FIELD_RENUMBERED", policy.breaking, format!("{name}.{}", field.name), format!("field number changed from {number} to {}", candidate.number), "Retain the field number and reserve the old number if it cannot be reused.");
                } else {
                    finding(
                        &mut findings,
                        "FIELD_REMOVED",
                        policy.breaking,
                        format!("{name}.{}#{number}", field.name),
                        "field was removed".into(),
                        "Reserve the removed field number and name to prevent unsafe reuse.",
                    );
                }
            }
            for (number, field) in new_fields {
                if !old_fields.contains_key(number)
                    && !old_fields
                        .values()
                        .any(|previous| previous.name == field.name)
                {
                    finding(&mut findings, "FIELD_ADDED", Severity::Info, format!("{name}.{}#{number}", field.name), "field was added".into(), "Use a new field number and ensure readers safely handle its default value.");
                }
            }
        } else if let Some((new_name, _)) = new.messages.iter().find(|(candidate, fields)| {
            candidate.rsplit('.').next() == name.rsplit('.').next() && *fields == old_fields
        }) {
            finding(&mut findings, "MESSAGE_MOVED", policy.breaking, name.clone(), format!("message moved to {new_name}"), "Preserve the fully qualified message name or migrate all generated clients and references.");
        } else {
            finding(
                &mut findings,
                "MESSAGE_REMOVED",
                policy.breaking,
                name.clone(),
                "message was removed".into(),
                "Keep the message or provide a migration for all referencing RPCs and fields.",
            );
        }
    }
    for (name, old_values) in &old.enums {
        if let Some(new_values) = new.enums.get(name) {
            for (value, number) in old_values {
                match new_values.get(value) {
                    None => finding(
                        &mut findings,
                        "ENUM_VALUE_REMOVED",
                        policy.breaking,
                        format!("{name}.{value}"),
                        format!("enum value {value} ({number}) was removed"),
                        "Retain the enum value and reserve its number and name.",
                    ),
                    Some(new_number) if new_number != number => finding(
                        &mut findings,
                        "ENUM_VALUE_RENUMBERED",
                        policy.breaking,
                        format!("{name}.{value}"),
                        format!("enum value number changed from {number} to {new_number}"),
                        "Keep the enum number and add a new value for changed semantics.",
                    ),
                    _ => {}
                }
            }
            for (value, number) in new_values {
                if !old_values.contains_key(value) {
                    finding(
                        &mut findings,
                        "ENUM_VALUE_ADDED",
                        policy.behavioral,
                        format!("{name}.{value}"),
                        format!("enum value {value} ({number}) was added"),
                        "Ensure clients handle unknown enum values safely.",
                    );
                }
            }
        } else {
            finding(
                &mut findings,
                "ENUM_REMOVED",
                policy.breaking,
                name.clone(),
                "enum was removed".into(),
                "Retain the enum or migrate all fields that reference it.",
            );
        }
    }
    for (name, old_methods) in &old.services {
        if let Some(new_methods) = new.services.get(name) {
            for (method, signature) in old_methods {
                let symbol = format!("{name}/{method}");
                match new_methods.get(method) {
                    None => finding(&mut findings, "RPC_REMOVED", policy.breaking, symbol, "RPC method was removed".into(), "Keep the method or expose a versioned replacement while clients migrate."),
                    Some(candidate) if signature.input != candidate.input || signature.output != candidate.output || signature.client_streaming != candidate.client_streaming || signature.server_streaming != candidate.server_streaming => finding(&mut findings, "RPC_SIGNATURE_CHANGED", policy.breaking, symbol, "RPC input, output, or streaming mode changed".into(), "Preserve the existing method signature and introduce a versioned RPC for the new contract."),
                    _ => {}
                }
            }
        } else if let Some(new_name) = new
            .services
            .keys()
            .find(|candidate| candidate.rsplit('.').next() == name.rsplit('.').next())
        {
            finding(&mut findings, "SERVICE_MOVED", policy.breaking, name.clone(), format!("service moved to {new_name}"), "Preserve the fully qualified service name or migrate clients and routing configuration.");
        } else {
            finding(
                &mut findings,
                "SERVICE_REMOVED",
                policy.breaking,
                name.clone(),
                "service was removed".into(),
                "Retain the service or publish a versioned replacement during migration.",
            );
        }
    }
    for (path, package) in &old.files {
        if let Some(new_package) = new.files.get(path) {
            if package != new_package {
                finding(&mut findings, "PACKAGE_MOVED", policy.breaking, path.clone(), format!("package changed from '{package}' to '{new_package}'"), "Preserve the protobuf package or migrate consumers to the new fully qualified names.");
            }
        }
    }
    let known: BTreeSet<_> = old
        .messages
        .keys()
        .chain(old.enums.keys())
        .chain(old.services.keys())
        .cloned()
        .collect();
    for symbol in new
        .messages
        .keys()
        .chain(new.enums.keys())
        .chain(new.services.keys())
    {
        if !known.contains(symbol) {
            finding(
                &mut findings,
                "SYMBOL_ADDED",
                Severity::Info,
                symbol.clone(),
                "top-level symbol was added".into(),
                "Check references and generated client behavior for the added symbol.",
            );
        }
    }
    findings
        .sort_by(|a, b| (&a.symbol, &a.code, &a.message).cmp(&(&b.symbol, &b.code, &b.message)));
    let compatible = !findings.iter().any(|f| f.severity == Severity::Error);
    Ok(Report {
        compatible,
        findings,
    })
}

pub fn decode_and_compare(old: &[u8], new: &[u8], policy: Policy) -> Result<Report, String> {
    compare(&load(old)?, &load(new)?, policy)
}
