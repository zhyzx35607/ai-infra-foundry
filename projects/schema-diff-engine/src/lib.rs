use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schema {
    pub root: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub path: String,
    pub message: String,
}

impl Schema {
    pub fn parse_str(input: &str) -> Result<Self, String> {
        let root: Value = serde_json::from_str(input).map_err(|e| format!("invalid JSON: {e}"))?;
        if !root.is_object() {
            return Err("schema root must be an object".into());
        }
        Ok(Self { root })
    }

    pub fn parse_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse_str(&text)
    }

    pub fn resolve_refs(&self) -> Result<Value, Vec<Diagnostic>> {
        let mut stack = Vec::new();
        resolve_value(&self.root, &self.root, "#", &mut stack)
    }
}

fn resolve_value(
    value: &Value,
    root: &Value,
    path: &str,
    stack: &mut Vec<String>,
) -> Result<Value, Vec<Diagnostic>> {
    if let Some(reference) = value.get("$ref").and_then(Value::as_str) {
        if stack.iter().any(|r| r == reference) {
            return Err(vec![Diagnostic {
                path: path.into(),
                message: format!(
                    "cyclic $ref resolution: {} -> {reference}",
                    stack.join(" -> ")
                ),
            }]);
        }
        let target = resolve_pointer(root, reference).ok_or_else(|| {
            vec![Diagnostic {
                path: path.into(),
                message: format!("unresolved or unsupported $ref '{reference}'"),
            }]
        })?;
        stack.push(reference.to_owned());
        let result = resolve_value(target, root, path, stack);
        stack.pop();
        let mut resolved = result?;
        if let (Some(dst), Some(src)) = (resolved.as_object_mut(), value.as_object()) {
            for (key, val) in src {
                if key != "$ref" {
                    dst.insert(key.clone(), val.clone());
                }
            }
        }
        return Ok(resolved);
    }
    match value {
        Value::Object(object) => {
            let mut output = Map::new();
            for (key, child) in object {
                output.insert(
                    key.clone(),
                    resolve_value(child, root, &format!("{path}/{key}"), stack)?,
                );
            }
            Ok(Value::Object(output))
        }
        Value::Array(array) => array
            .iter()
            .enumerate()
            .map(|(i, v)| resolve_value(v, root, &format!("{path}/{i}"), stack))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        _ => Ok(value.clone()),
    }
}

fn resolve_pointer(root: &Value, reference: &str) -> Option<&Value> {
    if reference == "#" {
        return Some(root);
    }
    let pointer = reference.strip_prefix('#')?;
    root.pointer(pointer)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Backward,
    Forward,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Breaking,
    Safe,
    Informational,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub kind: String,
    pub severity: Severity,
    pub direction: Direction,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MigrationStep {
    pub path: String,
    pub operation: String,
    pub safe: bool,
    pub lossy: bool,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub compatible_backward: bool,
    pub compatible_forward: bool,
    pub changes: Vec<Change>,
    pub migration: Vec<MigrationStep>,
}

pub fn compare(old: &Schema, new: &Schema) -> Result<Report, Vec<Diagnostic>> {
    let old = old.resolve_refs()?;
    let new = new.resolve_refs()?;
    let mut changes = Vec::new();
    let mut migration = Vec::new();
    compare_node(&old, &new, "$", &mut changes, &mut migration);
    let compatible_backward = !changes
        .iter()
        .any(|c| c.direction == Direction::Backward && c.severity == Severity::Breaking);
    let compatible_forward = !changes
        .iter()
        .any(|c| c.direction == Direction::Forward && c.severity == Severity::Breaking);
    Ok(Report {
        compatible_backward,
        compatible_forward,
        changes,
        migration,
    })
}

fn emit(
    changes: &mut Vec<Change>,
    path: &str,
    kind: &str,
    severity: Severity,
    direction: Direction,
    explanation: &str,
) {
    changes.push(Change {
        path: path.into(),
        kind: kind.into(),
        severity,
        direction,
        explanation: explanation.into(),
    });
}

fn compare_node(
    old: &Value,
    new: &Value,
    path: &str,
    changes: &mut Vec<Change>,
    migration: &mut Vec<MigrationStep>,
) {
    if old == new {
        return;
    }
    let old_type = schema_types(old);
    let new_type = schema_types(new);
    if old_type != new_type && !old_type.is_empty() && !new_type.is_empty() {
        emit(
            changes,
            path,
            "type_changed",
            Severity::Breaking,
            Direction::Backward,
            "new schema accepts a different value type",
        );
        emit(
            changes,
            path,
            "type_changed",
            Severity::Breaking,
            Direction::Forward,
            "old schema accepts a different value type",
        );
        migration.push(step(
            path,
            "convert_type",
            false,
            true,
            "type conversion may lose information",
        ));
    }
    compare_enum(old, new, path, changes, migration);
    compare_bounds(old, new, path, changes);
    let old_required = string_set(old.get("required"));
    let new_required = string_set(new.get("required"));
    for key in new_required.difference(&old_required) {
        let field_path = format!("{path}.{}", key);
        emit(
            changes,
            &field_path,
            "required_added",
            Severity::Breaking,
            Direction::Backward,
            "new consumers require a field absent from old instances",
        );
        migration.push(step(
            &field_path,
            "supply_default",
            false,
            false,
            "new required field needs an explicit default",
        ));
    }
    for key in old_required.difference(&new_required) {
        let field_path = format!("{path}.{}", key);
        emit(
            changes,
            &field_path,
            "required_removed",
            Severity::Safe,
            Direction::Backward,
            "field is no longer required",
        );
    }
    let old_props = properties(old);
    let new_props = properties(new);
    for (name, schema) in &new_props {
        if !old_props.contains_key(name) {
            let p = format!("{path}.{}", name);
            let required = new_required.contains(name);
            emit(
                changes,
                &p,
                "field_added",
                if required {
                    Severity::Breaking
                } else {
                    Severity::Safe
                },
                if required {
                    Direction::Backward
                } else {
                    Direction::Backward
                },
                if required {
                    "required field added"
                } else {
                    "optional field added"
                },
            );
            if required {
                let default = schema.get("default");
                migration.push(step(
                    &p,
                    if default.is_some() {
                        "apply_default"
                    } else {
                        "supply_value"
                    },
                    default.is_some(),
                    false,
                    if default.is_some() {
                        "declared schema default can populate this field"
                    } else {
                        "required field has no declared default"
                    },
                ));
            } else {
                migration.push(step(
                    &p,
                    "preserve_or_omit",
                    true,
                    false,
                    "optional field can be omitted safely",
                ));
            }
        } else {
            compare_node(
                old_props[name],
                schema,
                &format!("{path}.{}", name),
                changes,
                migration,
            );
        }
    }
    for name in old_props
        .keys()
        .filter(|name| !new_props.contains_key(*name))
    {
        let p = format!("{path}.{}", name);
        emit(
            changes,
            &p,
            "field_removed",
            Severity::Breaking,
            Direction::Forward,
            "new schema no longer accepts this field",
        );
        migration.push(step(
            &p,
            "drop_field",
            false,
            true,
            "removed field data would be discarded",
        ));
    }
    compare_nested_combinators(old, new, path, changes, migration);
}

fn compare_enum(
    old: &Value,
    new: &Value,
    path: &str,
    changes: &mut Vec<Change>,
    migration: &mut Vec<MigrationStep>,
) {
    let (Some(a), Some(b)) = (
        old.get("enum").and_then(Value::as_array),
        new.get("enum").and_then(Value::as_array),
    ) else {
        return;
    };
    let before: BTreeSet<String> = a.iter().map(Value::to_string).collect();
    let after: BTreeSet<String> = b.iter().map(Value::to_string).collect();
    for value in before.difference(&after) {
        emit(
            changes,
            path,
            "enum_value_removed",
            Severity::Breaking,
            Direction::Forward,
            &format!("old value {value} is rejected by the new schema"),
        );
        migration.push(step(
            path,
            "map_enum_value",
            false,
            true,
            &format!("removed value {value} needs an explicit replacement"),
        ));
    }
    for value in after.difference(&before) {
        emit(
            changes,
            path,
            "enum_value_added",
            Severity::Breaking,
            Direction::Backward,
            &format!("new value {value} may be unknown to old consumers"),
        );
    }
}

fn compare_bounds(old: &Value, new: &Value, path: &str, changes: &mut Vec<Change>) {
    for (key, tightened) in [
        ("minimum", |a: f64, b: f64| b > a),
        ("exclusiveMinimum", |a: f64, b: f64| b > a),
        ("maximum", |a: f64, b: f64| b < a),
        ("exclusiveMaximum", |a: f64, b: f64| b < a),
    ] {
        if let (Some(a), Some(b)) = (
            old.get(key).and_then(Value::as_f64),
            new.get(key).and_then(Value::as_f64),
        ) {
            if tightened(a, b) {
                emit(
                    changes,
                    path,
                    "numeric_bound_tightened",
                    Severity::Breaking,
                    Direction::Forward,
                    &format!("{key} narrowed the accepted values"),
                );
            } else if a != b {
                emit(
                    changes,
                    path,
                    "numeric_bound_widened",
                    Severity::Safe,
                    Direction::Backward,
                    &format!("{key} widened the accepted values"),
                );
            }
        } else if old.get(key).is_none() && new.get(key).is_some() {
            emit(
                changes,
                path,
                "numeric_bound_added",
                Severity::Breaking,
                Direction::Forward,
                &format!("{key} restricts values previously accepted"),
            );
        } else if old.get(key).is_some() && new.get(key).is_none() {
            emit(
                changes,
                path,
                "numeric_bound_removed",
                Severity::Safe,
                Direction::Backward,
                &format!("{key} restriction was removed"),
            );
        }
    }
}

fn compare_nested_combinators(
    old: &Value,
    new: &Value,
    path: &str,
    changes: &mut Vec<Change>,
    migration: &mut Vec<MigrationStep>,
) {
    for key in ["oneOf", "anyOf", "allOf"] {
        if let (Some(a), Some(b)) = (
            old.get(key).and_then(Value::as_array),
            new.get(key).and_then(Value::as_array),
        ) {
            if a.len() != b.len() {
                emit(
                    changes,
                    path,
                    "union_changed",
                    Severity::Breaking,
                    Direction::Backward,
                    "union alternatives changed and require branch-by-branch review",
                );
                migration.push(step(
                    path,
                    "transform_union",
                    false,
                    true,
                    "union branch mapping is ambiguous",
                ));
            }
            for (i, (left, right)) in a.iter().zip(b).enumerate() {
                compare_node(
                    left,
                    right,
                    &format!("{path}.{key}[{i}]"),
                    changes,
                    migration,
                );
            }
        } else if new.get(key).is_some() && old.get(key).is_none() {
            emit(
                changes,
                path,
                "union_added",
                Severity::Informational,
                Direction::Backward,
                "schema added a union constraint",
            );
        }
    }
    if let (Some(a), Some(b)) = (old.get("items"), new.get("items")) {
        compare_node(a, b, &format!("{path}[]"), changes, migration);
    }
}

fn step(path: &str, operation: &str, safe: bool, lossy: bool, explanation: &str) -> MigrationStep {
    MigrationStep {
        path: path.into(),
        operation: operation.into(),
        safe,
        lossy,
        explanation: explanation.into(),
    }
}
fn string_set(value: Option<&Value>) -> BTreeSet<String> {
    value
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}
fn properties(value: &Value) -> BTreeMap<String, &Value> {
    value
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| p.iter().map(|(k, v)| (k.clone(), v)).collect())
        .unwrap_or_default()
}
fn schema_types(value: &Value) -> BTreeSet<String> {
    match value.get("type") {
        Some(Value::String(s)) => [s.clone()].into_iter().collect(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => BTreeSet::new(),
    }
}

pub fn compare_files(old: impl AsRef<Path>, new: impl AsRef<Path>) -> Result<Report, String> {
    compare(&Schema::parse_file(old)?, &Schema::parse_file(new)?).map_err(|d| {
        d.into_iter()
            .map(|x| format!("{}: {}", x.path, x.message))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

pub fn stable_json(report: &Report) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(report)
}
