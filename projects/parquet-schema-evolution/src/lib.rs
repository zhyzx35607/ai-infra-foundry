use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_FIELDS: usize = 100_000;
pub const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataType {
    Primitive { name: String },
    Struct { fields: Vec<Field> },
    List { element: Box<Field> },
    Map { key: Box<Field>, value: Box<Field> },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Field {
    pub name: String,
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub logical_type: Option<String>,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(rename = "type")]
    pub data_type: DataType,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Schema {
    pub version: String,
    pub fields: Vec<Field>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Breaking,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Remediation {
    BackfillOrDefault,
    RestoreField,
    WidenType,
    PreserveNullability,
    AssignNewIdentifier,
    ReconcileLogicalType,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Finding {
    pub code: String,
    pub path: String,
    pub severity: Severity,
    pub remediation: Remediation,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Report {
    pub source_version: String,
    pub target_version: String,
    pub compatible: bool,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Matrix {
    pub versions: Vec<String>,
    pub comparisons: Vec<Report>,
}

pub fn parse_schema(input: &str) -> Result<Schema, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("schema exceeds {MAX_INPUT_BYTES} bytes"));
    }
    let schema: Schema =
        serde_json::from_str(input).map_err(|e| format!("invalid schema JSON: {e}"))?;
    validate(&schema)?;
    Ok(schema)
}

pub fn validate(schema: &Schema) -> Result<(), String> {
    if schema.version.trim().is_empty() {
        return Err("schema version must not be empty".into());
    }
    let mut ids = BTreeSet::new();
    let mut count = 0;
    validate_fields(&schema.fields, "$", 0, &mut ids, &mut count)
}

fn validate_fields(
    fields: &[Field],
    parent: &str,
    depth: usize,
    ids: &mut BTreeSet<i64>,
    count: &mut usize,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("schema nesting exceeds {MAX_DEPTH} at {parent}"));
    }
    let mut names = BTreeSet::new();
    for field in fields {
        *count += 1;
        if *count > MAX_FIELDS {
            return Err(format!("schema exceeds {MAX_FIELDS} fields"));
        }
        if field.name.is_empty() || field.name.contains('.') {
            return Err(format!("invalid field name '{}' at {parent}", field.name));
        }
        if !names.insert(field.name.as_str()) {
            return Err(format!("duplicate field name '{}' at {parent}", field.name));
        }
        if let Some(id) = field.id {
            if id <= 0 {
                return Err(format!(
                    "field identifier must be positive at {}",
                    path(parent, &field.name)
                ));
            }
            if !ids.insert(id) {
                return Err(format!("duplicate field identifier {id} in schema"));
            }
        }
        let current = path(parent, &field.name);
        if let Some(default) = &field.default {
            if !default_matches(default, &field.data_type) {
                return Err(format!("default does not match field type at {current}"));
            }
        }
        match &field.data_type {
            DataType::Primitive { name } if !is_primitive(name) => {
                return Err(format!("unsupported primitive type '{name}' at {current}"))
            }
            DataType::Struct { fields } => {
                validate_fields(fields, &current, depth + 1, ids, count)?
            }
            DataType::List { element } => validate_fields(
                std::slice::from_ref(element),
                &format!("{current}[]"),
                depth + 1,
                ids,
                count,
            )?,
            DataType::Map { key, value } => {
                validate_fields(
                    std::slice::from_ref(key),
                    &format!("{current}{{key}}"),
                    depth + 1,
                    ids,
                    count,
                )?;
                validate_fields(
                    std::slice::from_ref(value),
                    &format!("{current}{{value}}"),
                    depth + 1,
                    ids,
                    count,
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_primitive(s: &str) -> bool {
    matches!(
        s,
        "boolean"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "float32"
            | "float64"
            | "string"
            | "binary"
    )
}

fn default_matches(value: &Value, ty: &DataType) -> bool {
    match ty {
        DataType::Primitive { name } => match name.as_str() {
            "boolean" => value.is_boolean(),
            "string" => value.is_string(),
            "binary" => value.is_string(),
            "float32" | "float64" => value.is_number(),
            "int8" => value.as_i64().is_some_and(|n| i8::try_from(n).is_ok()),
            "int16" => value.as_i64().is_some_and(|n| i16::try_from(n).is_ok()),
            "int32" => value.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
            "int64" => value.as_i64().is_some(),
            "uint8" => value.as_u64().is_some_and(|n| u8::try_from(n).is_ok()),
            "uint16" => value.as_u64().is_some_and(|n| u16::try_from(n).is_ok()),
            "uint32" => value.as_u64().is_some_and(|n| u32::try_from(n).is_ok()),
            "uint64" => value.as_u64().is_some(),
            _ => false,
        },
        DataType::Struct { fields } => value.as_object().is_some_and(|obj| {
            fields.iter().all(|f| {
                obj.get(&f.name)
                    .is_some_and(|v| default_matches(v, &f.data_type))
                    || f.nullable && obj.get(&f.name).is_some_and(Value::is_null)
                    || f.default.is_some()
            })
        }),
        DataType::List { .. } => value.as_array().is_some(),
        DataType::Map { .. } => value.is_object(),
    }
}

fn path(parent: &str, name: &str) -> String {
    if parent == "$" {
        format!("$.{name}")
    } else {
        format!("{parent}.{name}")
    }
}

pub fn compare(source: &Schema, target: &Schema) -> Report {
    let mut findings = Vec::new();
    let old_ids = id_paths(&source.fields, "$", BTreeMap::new());
    let new_ids = id_paths(&target.fields, "$", BTreeMap::new());
    for (id, old_path) in &old_ids {
        if let Some(new_path) = new_ids.get(id) {
            if old_path != new_path {
                findings.push(Finding { code: "identifier_reused".into(), path: new_path.clone(), severity: Severity::Breaking, remediation: Remediation::AssignNewIdentifier, message: format!("field id {id} moved from {old_path} to {new_path}; IDs identify one field across versions") });
            }
        }
    }
    compare_fields(
        &source.fields,
        &target.fields,
        "$",
        &old_ids,
        &new_ids,
        &mut findings,
    );
    findings.sort_by(|a, b| (&a.path, &a.code, &a.message).cmp(&(&b.path, &b.code, &b.message)));
    findings.dedup();
    let compatible = findings.iter().all(|f| f.severity != Severity::Breaking);
    Report {
        source_version: source.version.clone(),
        target_version: target.version.clone(),
        compatible,
        findings,
    }
}

fn id_paths(
    fields: &[Field],
    parent: &str,
    mut ids: BTreeMap<i64, String>,
) -> BTreeMap<i64, String> {
    for f in fields {
        let p = path(parent, &f.name);
        if let Some(id) = f.id {
            ids.insert(id, p.clone());
        }
        match &f.data_type {
            DataType::Struct { fields } => ids = id_paths(fields, &p, ids),
            DataType::List { element } => {
                ids = id_paths(std::slice::from_ref(element), &format!("{p}[]"), ids)
            }
            DataType::Map { key, value } => {
                ids = id_paths(std::slice::from_ref(key), &format!("{p}{{key}}"), ids);
                ids = id_paths(std::slice::from_ref(value), &format!("{p}{{value}}"), ids);
            }
            DataType::Primitive { .. } => {}
        }
    }
    ids
}

fn compare_fields(
    old: &[Field],
    new: &[Field],
    parent: &str,
    old_ids: &BTreeMap<i64, String>,
    new_ids: &BTreeMap<i64, String>,
    out: &mut Vec<Finding>,
) {
    let mut matched = BTreeSet::new();
    for before in old {
        let p = path(parent, &before.name);
        let found = before
            .id
            .and_then(|id| new.iter().position(|f| f.id == Some(id)))
            .or_else(|| {
                if before.id.is_some() {
                    None
                } else {
                    new.iter()
                        .position(|f| f.id.is_none() && f.name == before.name)
                }
            });
        if let Some(index) = found {
            matched.insert(index);
            let after = &new[index];
            compare_field(before, after, &p, old_ids, new_ids, out);
        } else if before.id.is_some_and(|id| new_ids.contains_key(&id)) {
            // The moved identifier has a dedicated finding; suppress misleading remove/add noise.
        } else {
            out.push(Finding {
                code: "field_removed".into(),
                path: p,
                severity: Severity::Breaking,
                remediation: Remediation::RestoreField,
                message: "removing a field can break readers expecting it".into(),
            });
        }
    }
    for (index, after) in new.iter().enumerate() {
        if matched.contains(&index) {
            continue;
        }
        let p = path(parent, &after.name);
        let reused = after.id.is_some_and(|id| old_ids.contains_key(&id));
        if reused {
            continue;
        }
        let has_default = after.default.is_some();
        let severity = if after.nullable || has_default {
            Severity::Info
        } else {
            Severity::Breaking
        };
        let remediation = Remediation::BackfillOrDefault;
        out.push(Finding {
            code: if severity == Severity::Breaking {
                "required_field_added"
            } else {
                "field_added"
            }
            .into(),
            path: p,
            severity,
            remediation,
            message: if after.nullable {
                "adding a nullable field is safe for existing rows".into()
            } else if has_default {
                "required field has a default used to materialize existing rows".into()
            } else {
                "required field has no default for existing rows".into()
            },
        });
    }
}

fn compare_field(
    old: &Field,
    new: &Field,
    p: &str,
    old_ids: &BTreeMap<i64, String>,
    new_ids: &BTreeMap<i64, String>,
    out: &mut Vec<Finding>,
) {
    if old.name != new.name {
        out.push(Finding {
            code: "field_renamed".into(),
            path: p.into(),
            severity: Severity::Info,
            remediation: Remediation::AssignNewIdentifier,
            message: format!(
                "field renamed from '{}' to '{}' while retaining identity",
                old.name, new.name
            ),
        });
    }
    if old.nullable && !new.nullable {
        let has_default = new.default.is_some();
        out.push(Finding { code: "nullability_tightened".into(), path: p.into(), severity: if has_default { Severity::Warning } else { Severity::Breaking }, remediation: Remediation::PreserveNullability, message: if has_default { "nullable field became required; default can backfill null or absent values, but readers may still reject nulls".into() } else { "nullable field became required without a backfill default".into() } });
    } else if !old.nullable && new.nullable {
        out.push(Finding {
            code: "nullability_relaxed".into(),
            path: p.into(),
            severity: Severity::Info,
            remediation: Remediation::PreserveNullability,
            message: "required field became nullable".into(),
        });
    }
    if old.logical_type != new.logical_type {
        out.push(Finding {
            code: "logical_type_changed".into(),
            path: p.into(),
            severity: Severity::Breaking,
            remediation: Remediation::ReconcileLogicalType,
            message: format!(
                "logical type changed from {:?} to {:?}",
                old.logical_type, new.logical_type
            ),
        });
    }
    compare_type(&old.data_type, &new.data_type, p, old_ids, new_ids, out);
}

fn compare_type(
    old: &DataType,
    new: &DataType,
    p: &str,
    old_ids: &BTreeMap<i64, String>,
    new_ids: &BTreeMap<i64, String>,
    out: &mut Vec<Finding>,
) {
    match (old, new) {
        (DataType::Primitive { name: a }, DataType::Primitive { name: b }) if a == b => {}
        (DataType::Primitive { name: a }, DataType::Primitive { name: b }) if widens(a, b) => out
            .push(Finding {
                code: "type_widened".into(),
                path: p.into(),
                severity: Severity::Info,
                remediation: Remediation::WidenType,
                message: format!("type widened from {a} to {b}"),
            }),
        (DataType::Primitive { name: a }, DataType::Primitive { name: b }) => out.push(Finding {
            code: "type_changed".into(),
            path: p.into(),
            severity: Severity::Breaking,
            remediation: Remediation::WidenType,
            message: format!(
                "type changed from {a} to {b}; conversion is not a supported lossless widening"
            ),
        }),
        (DataType::Struct { fields: a }, DataType::Struct { fields: b }) => {
            compare_fields(a, b, p, old_ids, new_ids, out)
        }
        (DataType::List { element: a }, DataType::List { element: b }) => {
            compare_field(a, b, &format!("{p}[]"), old_ids, new_ids, out)
        }
        (DataType::Map { key: ak, value: av }, DataType::Map { key: bk, value: bv }) => {
            compare_field(ak, bk, &format!("{p}{{key}}"), old_ids, new_ids, out);
            compare_field(av, bv, &format!("{p}{{value}}"), old_ids, new_ids, out);
        }
        _ => out.push(Finding {
            code: "type_changed".into(),
            path: p.into(),
            severity: Severity::Breaking,
            remediation: Remediation::WidenType,
            message: "nested type shape changed".into(),
        }),
    }
}

fn widens(old: &str, new: &str) -> bool {
    matches!(
        (old, new),
        ("int8", "int16" | "int32" | "int64")
            | ("int16", "int32" | "int64")
            | ("int32", "int64")
            | ("uint8", "uint16" | "uint32" | "uint64")
            | ("uint16", "uint32" | "uint64")
            | ("uint32", "uint64")
            | ("float32", "float64")
    )
}

pub fn matrix(schemas: &[Schema]) -> Matrix {
    let mut ordered: Vec<&Schema> = schemas.iter().collect();
    ordered.sort_by(|a, b| a.version.cmp(&b.version));
    let versions = ordered.iter().map(|s| s.version.clone()).collect();
    let mut comparisons = Vec::new();
    for i in 0..ordered.len() {
        for j in i + 1..ordered.len() {
            comparisons.push(compare(ordered[i], ordered[j]));
        }
    }
    Matrix {
        versions,
        comparisons,
    }
}
