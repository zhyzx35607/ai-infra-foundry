//! Bounded comparison of JSON-described key-value protocols.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 1_048_576;
pub const MAX_OPERATIONS: usize = 256;
pub const MAX_FIELDS: usize = 128;
pub const MAX_ENUM_VALUES: usize = 256;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub version: u32,
    pub operations: BTreeMap<String, Operation>,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    #[serde(default)] pub request: Message,
    #[serde(default)] pub response: Message,
    #[serde(default)] pub errors: BTreeMap<String, Message>,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    #[serde(default)] pub fields: BTreeMap<String, Field>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    #[serde(rename = "type")] pub kind: TypeSpec,
    #[serde(default)] pub required: bool,
    #[serde(default)] pub default: Option<serde_json::Value>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum TypeSpec {
    Named(String),
    Detailed { kind: String, #[serde(default)] values: Vec<String>, #[serde(default)] items: Option<Box<TypeSpec>> },
}
impl TypeSpec {
    fn kind(&self) -> &str { match self { Self::Named(s) => s, Self::Detailed { kind, .. } => kind } }
    fn values(&self) -> &[String] { match self { Self::Detailed { values, .. } => values, _ => &[] } }
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all="snake_case")]
pub enum Direction { OldClientNewServer, NewClientOldServer, OldServerNewClient, NewServerOldClient }
#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all="lowercase")]
pub enum Severity { Warning, Breaking }
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub operation: String,
    pub direction: Direction,
    pub severity: Severity,
    pub code: String,
    pub evidence: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report { pub baseline_version: u32, pub candidate_version: u32, pub compatible: bool, pub findings: Vec<Finding> }

pub fn parse(input: &[u8]) -> Result<Schema, String> {
    if input.len() > MAX_INPUT_BYTES { return Err(format!("schema exceeds {MAX_INPUT_BYTES} byte limit")); }
    let schema: Schema = serde_json::from_slice(input).map_err(|e| format!("invalid schema JSON: {e}"))?;
    validate(&schema)?;
    Ok(schema)
}
fn validate(s: &Schema) -> Result<(), String> {
    if s.version == 0 { return Err("version must be positive".into()); }
    if s.operations.len() > MAX_OPERATIONS { return Err(format!("operation count exceeds {MAX_OPERATIONS}")); }
    for (op, spec) in &s.operations {
        valid_name(op)?;
        if spec.errors.len() > MAX_ENUM_VALUES { return Err(format!("operation {op}: too many error variants")); }
        for (name, msg) in [(&"request".to_string(), &spec.request), (&"response".to_string(), &spec.response)] {
            validate_fields(op, name, msg)?;
        }
        for (error, msg) in &spec.errors { valid_name(error)?; validate_fields(op, error, msg)?; }
    }
    Ok(())
}
fn valid_name(s: &str) -> Result<(), String> {
    if s.is_empty() || s.len() > 128 || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') { return Err(format!("invalid name {s:?}")); }
    Ok(())
}
fn validate_fields(op: &str, section: &str, msg: &Message) -> Result<(), String> {
    if msg.fields.len() > MAX_FIELDS { return Err(format!("operation {op} {section}: too many fields")); }
    for (name, f) in &msg.fields {
        valid_name(name)?;
        let kind = f.kind.kind();
        if !["string", "bytes", "bool", "int", "uint", "float", "object", "array", "enum"].contains(&kind) { return Err(format!("operation {op} {section}.{name}: unknown type {kind:?}")); }
        if kind == "enum" {
            let values = f.kind.values();
            if values.is_empty() || values.len() > MAX_ENUM_VALUES { return Err(format!("operation {op} {section}.{name}: enum must have 1..={MAX_ENUM_VALUES} values")); }
            let unique: BTreeSet<_> = values.iter().collect();
            if unique.len() != values.len() { return Err(format!("operation {op} {section}.{name}: duplicate enum value")); }
        }
        if let TypeSpec::Detailed { items: Some(item), .. } = &f.kind {
            if item.kind() == "" { return Err(format!("operation {op} {section}.{name}: invalid array item type")); }
        }
    }
    Ok(())
}

pub fn compare(old: &Schema, new: &Schema) -> Report {
    let mut findings = Vec::new();
    for op_name in old.operations.keys().chain(new.operations.keys()).collect::<BTreeSet<_>>() {
        match (old.operations.get(op_name), new.operations.get(op_name)) {
            (Some(a), Some(b)) => {
                compare_message(op_name, "request", &a.request, &b.request, true, &mut findings);
                compare_message(op_name, "response", &a.response, &b.response, false, &mut findings);
                for error in a.errors.keys().chain(b.errors.keys()).collect::<BTreeSet<_>>() {
                    match (a.errors.get(error), b.errors.get(error)) {
                        (Some(x), Some(y)) => compare_message(&format!("{op_name}.error.{error}"), "error", x, y, false, &mut findings),
                        (Some(_), None) => push(&mut findings, &format!("{op_name}.error.{error}"), Direction::OldClientNewServer, Severity::Breaking, "error_variant_removed", "baseline error variant is absent from candidate"),
                        (None, Some(_)) => push(&mut findings, &format!("{op_name}.error.{error}"), Direction::NewClientOldServer, Severity::Breaking, "error_variant_added", "candidate error variant is unknown to baseline server"),
                        _ => {}
                    }
                }
            }
            (Some(_), None) => push(&mut findings, op_name, Direction::OldClientNewServer, Severity::Breaking, "operation_removed", "baseline operation is absent from candidate"),
            (None, Some(_)) => push(&mut findings, op_name, Direction::NewClientOldServer, Severity::Breaking, "operation_added", "candidate operation is unknown to baseline server"),
            _ => {}
        }
    }
    findings.sort_by(|a,b| (&a.operation, &a.code, &a.direction, &a.evidence).cmp(&(&b.operation, &b.code, &b.direction, &b.evidence)));
    Report { baseline_version: old.version, candidate_version: new.version, compatible: !findings.iter().any(|f| f.severity == Severity::Breaking), findings }
}
fn compare_message(op: &str, section: &str, old: &Message, new: &Message, request: bool, out: &mut Vec<Finding>) {
    for name in old.fields.keys().chain(new.fields.keys()).collect::<BTreeSet<_>>() {
        let label = format!("{section}.{name}");
        match (old.fields.get(name), new.fields.get(name)) {
            (Some(a), Some(b)) => {
                let (old_to_new, new_to_old) = if request { (Direction::OldClientNewServer, Direction::NewClientOldServer) } else { (Direction::OldServerNewClient, Direction::NewServerOldClient) };
                if a.kind.kind() != b.kind.kind() {
                    push(out, op, old_to_new.clone(), Severity::Breaking, "field_type_changed", &format!("{label} type changed from {} to {}", a.kind.kind(), b.kind.kind()));
                    push(out, op, new_to_old.clone(), Severity::Breaking, "field_type_changed", &format!("{label} type changed from {} to {}", b.kind.kind(), a.kind.kind()));
                } else if a.kind.kind() == "enum" {
                    let av: BTreeSet<_> = a.kind.values().iter().collect(); let bv: BTreeSet<_> = b.kind.values().iter().collect();
                    for v in bv.difference(&av) { push(out, op, old_to_new.clone(), Severity::Breaking, "enum_value_added", &format!("{label} candidate adds value {v:?} unknown to baseline peer")); }
                    for v in av.difference(&bv) { push(out, op, new_to_old.clone(), Severity::Breaking, "enum_value_removed", &format!("{label} baseline value {v:?} is absent from candidate")); }
                }
                if !a.required && b.required { push(out, op, old_to_new, Severity::Breaking, "field_became_required", &format!("{label} is optional in baseline and required in candidate")); }
                if a.required && !b.required { push(out, op, new_to_old.clone(), Severity::Breaking, "field_became_optional", &format!("{label} is required in baseline and optional in candidate")); }
                if a.default != b.default { push(out, op, if request {Direction::OldClientNewServer} else {Direction::OldServerNewClient}, Severity::Warning, "default_changed", &format!("{label} default changed from {} to {}", display_default(&a.default), display_default(&b.default))); }
            }
            (Some(a), None) => {
                if a.required { push(out, op, if request {Direction::OldClientNewServer} else {Direction::NewServerOldClient}, Severity::Breaking, "required_field_removed", &format!("required {label} exists in baseline only")); }
                else { push(out, op, if request {Direction::NewClientOldServer} else {Direction::OldServerNewClient}, Severity::Breaking, "field_removed", &format!("{label} exists in baseline only")); }
            }
            (None, Some(b)) => {
                if b.required { push(out, op, if request {Direction::NewClientOldServer} else {Direction::OldServerNewClient}, Severity::Breaking, "required_field_added", &format!("required {label} is candidate-only")); }
                else { push(out, op, if request {Direction::OldClientNewServer} else {Direction::NewServerOldClient}, Severity::Warning, "optional_field_added", &format!("optional {label} is candidate-only")); }
            }
            _ => {}
        }
    }
}
fn display_default(v: &Option<serde_json::Value>) -> String { v.as_ref().map_or_else(|| "<none>".into(), serde_json::Value::to_string) }
fn push(out: &mut Vec<Finding>, operation: &str, direction: Direction, severity: Severity, code: &str, evidence: &str) { out.push(Finding { operation: operation.into(), direction, severity, code: code.into(), evidence: evidence.into() }); }
