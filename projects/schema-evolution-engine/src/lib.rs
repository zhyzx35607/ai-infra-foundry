use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::{fmt, fs, path::Path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    Null,
    Boolean,
    Integer,
    Number,
    String,
    Array(Box<FieldType>),
    Record(BTreeMap<String, Field>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    #[serde(rename = "type")]
    pub field_type: FieldType,
    #[serde(default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub aliases: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionedSchema {
    pub version: String,
    pub schema: RecordSchema,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordSchema {
    pub fields: BTreeMap<String, Field>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError(pub String);

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
}
impl std::error::Error for SchemaError {}

impl VersionedSchema {
    pub fn parse_str(input: &str) -> Result<Self, SchemaError> {
        let value: Value = serde_json::from_str(input).map_err(|e| SchemaError(format!("invalid JSON: {e}")))?;
        Self::from_value(&value)
    }

    pub fn parse_file(path: impl AsRef<Path>) -> Result<Self, SchemaError> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|e| SchemaError(format!("{}: {e}", path.display())))?;
        Self::parse_str(&text)
    }

    pub fn from_value(value: &Value) -> Result<Self, SchemaError> {
        let object = value.as_object().ok_or_else(|| SchemaError("document must be an object".into()))?;
        let version = object.get("version").and_then(Value::as_str).filter(|v| !v.is_empty())
            .ok_or_else(|| SchemaError("version must be a non-empty string".into()))?.to_owned();
        let schema = object.get("schema").ok_or_else(|| SchemaError("schema is required".into()))?;
        let schema_obj = schema.as_object().ok_or_else(|| SchemaError("schema must be an object".into()))?;
        let fields_obj = schema_obj.get("fields").and_then(Value::as_object)
            .ok_or_else(|| SchemaError("schema.fields must be an object".into()))?;
        let mut fields = BTreeMap::new();
        for (name, field) in fields_obj {
            fields.insert(name.clone(), parse_field(field, &format!("schema.fields.{name}"))?);
        }
        Ok(Self { version, schema: RecordSchema { fields } })
    }
}

fn parse_field(value: &Value, path: &str) -> Result<Field, SchemaError> {
    let obj = value.as_object().ok_or_else(|| SchemaError(format!("{path} must be an object")))?;
    let ty = obj.get("type").ok_or_else(|| SchemaError(format!("{path}.type is required")))?;
    let field_type = parse_type(ty, obj, path)?;
    let optional = obj.get("optional").map(|v| v.as_bool().ok_or_else(|| SchemaError(format!("{path}.optional must be boolean"))))
        .transpose()?.unwrap_or(false);
    let default = obj.get("default").cloned();
    if let Some(value) = &default {
        if !accepts_value(&field_type, value) { return Err(SchemaError(format!("{path}.default does not match its field type"))); }
    }
    let aliases = obj.get("aliases").map(|v| {
        v.as_array().ok_or_else(|| SchemaError(format!("{path}.aliases must be an array")))?.iter()
            .map(|item| item.as_str().map(str::to_owned).ok_or_else(|| SchemaError(format!("{path}.aliases entries must be strings"))))
            .collect::<Result<BTreeSet<_>, _>>()
    }).transpose()?.unwrap_or_default();
    Ok(Field { field_type, optional, default, aliases })
}

fn parse_type(value: &Value, field: &serde_json::Map<String, Value>, path: &str) -> Result<FieldType, SchemaError> {
    let name = value.as_str().ok_or_else(|| SchemaError(format!("{path}.type must be a string")))?;
    match name {
        "null" => Ok(FieldType::Null), "boolean" => Ok(FieldType::Boolean), "integer" => Ok(FieldType::Integer),
        "number" => Ok(FieldType::Number), "string" => Ok(FieldType::String),
        "array" => {
            let item = field.get("items").ok_or_else(|| SchemaError(format!("{path}.items is required for arrays")))?;
            let item_obj = item.as_object().ok_or_else(|| SchemaError(format!("{path}.items must be a field object")))?;
            let item_type = item_obj.get("type").ok_or_else(|| SchemaError(format!("{path}.items.type is required")))?;
            Ok(FieldType::Array(Box::new(parse_type(item_type, item_obj, &format!("{path}.items"))?)))
        }
        "record" => {
            let fields = field.get("fields").and_then(Value::as_object).ok_or_else(|| SchemaError(format!("{path}.fields is required for records")))?;
            let mut parsed = BTreeMap::new();
            for (key, child) in fields { parsed.insert(key.clone(), parse_field(child, &format!("{path}.fields.{key}"))?); }
            Ok(FieldType::Record(parsed))
        }
        _ => Err(SchemaError(format!("{path}.type '{name}' is unsupported"))),
    }
}

fn accepts_value(ty: &FieldType, value: &Value) -> bool {
    match ty {
        FieldType::Null => value.is_null(), FieldType::Boolean => value.is_boolean(),
        FieldType::Integer => value.as_i64().is_some() || value.as_u64().is_some(),
        FieldType::Number => value.is_number(), FieldType::String => value.is_string(),
        FieldType::Array(item) => value.as_array().is_some_and(|xs| xs.iter().all(|x| accepts_value(item, x))),
        FieldType::Record(fields) => value.as_object().is_some_and(|obj| fields.iter().all(|(k, f)| obj.get(k).is_some_and(|v| accepts_value(&f.field_type, v)) || f.optional || f.default.is_some())),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction { Backward, Forward }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic { pub code: String, pub direction: Direction, pub path: String, pub message: String }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationOperation { pub operation: String, pub path: String, pub supported: bool, pub detail: String }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub from_version: String,
    pub to_version: String,
    pub compatible_backward: bool,
    pub compatible_forward: bool,
    pub compatible: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub migration: Vec<MigrationOperation>,
}

pub fn compare(old: &VersionedSchema, new: &VersionedSchema) -> Report {
    let mut report = Report { from_version: old.version.clone(), to_version: new.version.clone(), compatible_backward: true, compatible_forward: true, compatible: true, diagnostics: Vec::new(), migration: Vec::new() };
    compare_fields(&old.schema.fields, &new.schema.fields, "$", &mut report);
    report.diagnostics.sort_by(|a,b| (&a.path,&a.code,&a.direction).cmp(&(&b.path,&b.code,&b.direction)));
    report.migration.sort_by(|a,b| (&a.path,&a.operation).cmp(&(&b.path,&b.operation)));
    report.compatible_backward = !report.diagnostics.iter().any(|d| d.direction == Direction::Backward);
    report.compatible_forward = !report.diagnostics.iter().any(|d| d.direction == Direction::Forward);
    report.compatible = report.compatible_backward && report.compatible_forward;
    report
}

fn issue(report: &mut Report, code: &str, direction: Direction, path: &str, message: &str) {
    report.diagnostics.push(Diagnostic { code: code.into(), direction, path: path.into(), message: message.into() });
}

fn plan(report: &mut Report, operation: &str, path: &str, supported: bool, detail: &str) {
    report.migration.push(MigrationOperation { operation: operation.into(), path: path.into(), supported, detail: detail.into() });
}

fn compare_fields(old: &BTreeMap<String, Field>, new: &BTreeMap<String, Field>, path: &str, report: &mut Report) {
    for (name, new_field) in new {
        let field_path = format!("{path}.{name}");
        if let Some(old_name) = old.iter().find_map(|(candidate, f)| (candidate != name && f.aliases.contains(name)).then_some(candidate)) {
            plan(report, "rename_field", &field_path, true, &format!("rename from {old_name}"));
        }
        let previous = old.get(name).or_else(|| old.values().find(|f| f.aliases.contains(name)));
        if let Some(previous) = previous {
            compare_type(&previous.field_type, &new_field.field_type, &field_path, report);
            if previous.optional && !new_field.optional && new_field.default.is_none() {
                issue(report, "optional_to_required", Direction::Backward, &field_path, "field becomes required without a default");
                plan(report, "make_required", &field_path, false, "requires an explicit value for old records");
            } else if previous.optional && !new_field.optional {
                plan(report, "apply_default", &field_path, true, "populate missing values from the declared default");
            }
            if previous.default != new_field.default && new_field.default.is_some() { plan(report, "apply_default", &field_path, true, "new field default is available for missing values"); }
        } else {
            if new_field.optional || new_field.default.is_some() {
                plan(report, "add_field", &field_path, true, if new_field.default.is_some() { "add field using its default" } else { "add optional field" });
            } else {
                issue(report, "required_field_added", Direction::Backward, &field_path, "new required field has no default");
                plan(report, "add_field", &field_path, false, "required field has no default for old records");
            }
        }
    }
    for (name, _) in old.iter().filter(|(name, _)| !new.contains_key(*name) && !new.values().any(|f| f.aliases.contains(*name))) {
        let field_path = format!("{path}.{name}");
        issue(report, "field_removed", Direction::Forward, &field_path, "new schema no longer recognizes this field");
        plan(report, "remove_field", &field_path, false, "removing the field discards stored values");
    }
}

fn compare_type(old: &FieldType, new: &FieldType, path: &str, report: &mut Report) {
    if old == new { return; }
    match (old, new) {
        (FieldType::Integer, FieldType::Number) => plan(report, "widen_integer_to_number", path, true, "integer values are representable as numbers"),
        (FieldType::Record(a), FieldType::Record(b)) => compare_fields(a, b, path, report),
        (FieldType::Array(a), FieldType::Array(b)) => compare_type(a, b, &format!("{path}[]"), report),
        _ => {
            issue(report, "type_changed", Direction::Backward, path, "new reader may reject values written with the old type");
            issue(report, "type_changed", Direction::Forward, path, "old reader may reject values written with the new type");
            plan(report, "convert_type", path, false, "type conversion is unsupported without an explicit mapping");
        }
    }
}

pub fn stable_json(report: &Report) -> Result<String, serde_json::Error> { serde_json::to_string_pretty(report) }

#[cfg(test)]
mod tests {
    use super::*;
    fn schema(s: &str) -> VersionedSchema { VersionedSchema::parse_str(s).unwrap() }
    #[test]
    fn directional_changes_and_migration_are_reported() {
        let a = schema(r#"{"version":"1","schema":{"fields":{"id":{"type":"integer"}}}}"#);
        let b = schema(r#"{"version":"2","schema":{"fields":{"id":{"type":"number"},"label":{"type":"string","optional":true}}}}"#);
        let r = compare(&a,&b);
        assert!(r.compatible_backward && r.compatible_forward);
        assert!(r.migration.iter().any(|m| m.operation == "widen_integer_to_number" && m.supported));
        assert!(r.migration.iter().any(|m| m.operation == "add_field" && m.supported));
    }
    #[test]
    fn nested_breaking_change_and_bad_default_are_detected() {
        let a = schema(r#"{"version":"1","schema":{"fields":{"obj":{"type":"record","fields":{"x":{"type":"string","optional":true}}}}}}"#);
        let b = schema(r#"{"version":"2","schema":{"fields":{"obj":{"type":"record","fields":{"x":{"type":"string"}}}}}}"#);
        assert!(!compare(&a,&b).compatible_backward);
        assert!(VersionedSchema::parse_str(r#"{"version":"1","schema":{"fields":{"n":{"type":"integer","default":"bad"}}}}"#).is_err());
    }
}
