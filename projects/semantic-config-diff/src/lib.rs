use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_JSON_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Schema {
    pub version: String,
    pub fields: BTreeMap<String, Field>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Field {
    #[serde(rename = "type")]
    pub kind: ValueType,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enum_values: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    String,
    Integer,
    Number,
    Boolean,
    Object,
    Array,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Issue {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Added {
        path: String,
        value: Value,
    },
    Removed {
        path: String,
        value: Value,
    },
    Changed {
        path: String,
        before: Value,
        after: Value,
    },
    DefaultOnly {
        path: String,
        value: Value,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Diff {
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct MigrationStep {
    pub order: usize,
    pub action: String,
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct MigrationPlan {
    pub from_version: String,
    pub to_version: String,
    pub steps: Vec<MigrationStep>,
}

pub fn parse_bounded_json(bytes: &[u8]) -> Result<Value, String> {
    if bytes.len() > MAX_JSON_BYTES {
        return Err(format!("JSON input exceeds {} byte limit", MAX_JSON_BYTES));
    }
    serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON: {e}"))
}

fn matches_type(value: &Value, kind: ValueType) -> bool {
    match kind {
        ValueType::String => value.is_string(),
        ValueType::Integer => value.as_i64().is_some() || value.as_u64().is_some(),
        ValueType::Number => value.is_number(),
        ValueType::Boolean => value.is_boolean(),
        ValueType::Object => value.is_object(),
        ValueType::Array => value.is_array(),
    }
}

pub fn validate(schema: &Schema, config: &Value) -> Vec<Issue> {
    let mut issues = Vec::new();
    let Some(object) = config.as_object() else {
        return vec![Issue {
            path: "$".into(),
            message: "configuration must be an object".into(),
        }];
    };
    for (key, field) in &schema.fields {
        match object.get(key).or(field.default.as_ref()) {
            None if field.required => issues.push(Issue {
                path: key.clone(),
                message: "required field is missing".into(),
            }),
            None => {}
            Some(value) => {
                if !matches_type(value, field.kind) {
                    issues.push(Issue {
                        path: key.clone(),
                        message: format!("expected {:?}", field.kind).to_lowercase(),
                    });
                    continue;
                }
                if field
                    .enum_values
                    .as_ref()
                    .is_some_and(|values| !values.contains(value))
                {
                    issues.push(Issue {
                        path: key.clone(),
                        message: "value is not in enum".into(),
                    });
                }
                if let Some(n) = value.as_f64() {
                    if field.minimum.is_some_and(|bound| n < bound) {
                        issues.push(Issue {
                            path: key.clone(),
                            message: format!(
                                "value is below minimum {}",
                                field.minimum.unwrap_or_default()
                            ),
                        });
                    }
                    if field.maximum.is_some_and(|bound| n > bound) {
                        issues.push(Issue {
                            path: key.clone(),
                            message: format!(
                                "value exceeds maximum {}",
                                field.maximum.unwrap_or_default()
                            ),
                        });
                    }
                }
            }
        }
    }
    for key in object.keys() {
        if !schema.fields.contains_key(key) {
            issues.push(Issue {
                path: key.clone(),
                message: "unknown field".into(),
            });
        }
    }
    issues.sort_by(|a, b| a.path.cmp(&b.path).then(a.message.cmp(&b.message)));
    issues
}

fn resolved(schema: &Schema, config: &Value) -> BTreeMap<String, Value> {
    let object = config.as_object().expect("validated object");
    let mut values = BTreeMap::new();
    for (key, field) in &schema.fields {
        if let Some(value) = object.get(key) {
            values.insert(key.clone(), value.clone());
        } else if let Some(value) = &field.default {
            values.insert(key.clone(), value.clone());
        }
    }
    values
}

pub fn diff(schema: &Schema, before: &Value, after: &Value) -> Result<Diff, Vec<Issue>> {
    let mut issues = validate(schema, before);
    issues.extend(validate(schema, after));
    if !issues.is_empty() {
        return Err(issues);
    }
    let a = resolved(schema, before);
    let b = resolved(schema, after);
    let mut keys = BTreeSet::new();
    keys.extend(a.keys().cloned());
    keys.extend(b.keys().cloned());
    let mut changes = Vec::new();
    for key in keys {
        let old = a.get(&key);
        let new = b.get(&key);
        match (old, new) {
            (None, Some(v)) => changes.push(Change::Added {
                path: key,
                value: v.clone(),
            }),
            (Some(v), None) => changes.push(Change::Removed {
                path: key,
                value: v.clone(),
            }),
            (Some(x), Some(y)) if x != y => changes.push(Change::Changed {
                path: key,
                before: x.clone(),
                after: y.clone(),
            }),
            _ => {}
        }
    }
    // Explicitly supplied default values are semantically equivalent to omission; report their provenance only when one side is explicit.
    let ao = before.as_object().expect("validated object");
    let bo = after.as_object().expect("validated object");
    for (key, field) in &schema.fields {
        if let Some(default) = &field.default {
            let left_default = !ao.contains_key(key);
            let right_default = !bo.contains_key(key);
            if left_default != right_default && ao.get(key).or_else(|| bo.get(key)) == Some(default)
            {
                changes.push(Change::DefaultOnly {
                    path: key.clone(),
                    value: default.clone(),
                });
            }
        }
    }
    changes.sort_by(|a, b| change_path(a).cmp(change_path(b)));
    Ok(Diff { changes })
}

fn change_path(change: &Change) -> &str {
    match change {
        Change::Added { path, .. }
        | Change::Removed { path, .. }
        | Change::Changed { path, .. }
        | Change::DefaultOnly { path, .. } => path,
    }
}

fn lossless(from: ValueType, to: ValueType) -> bool {
    from == to || matches!((from, to), (ValueType::Integer, ValueType::Number))
}

pub fn plan_migration(from: &Schema, to: &Schema) -> Result<MigrationPlan, String> {
    if from.version == to.version {
        return Err("schema versions must differ".into());
    }
    let mut steps = Vec::new();
    for (name, old) in &from.fields {
        match to.fields.get(name) {
            None => return Err(format!("lossy migration: field {name} is removed")),
            Some(new) if !lossless(old.kind, new.kind) => {
                return Err(format!(
                    "ambiguous or lossy conversion for {name}: {:?} to {:?}",
                    old.kind, new.kind
                ))
            }
            Some(new)
                if new.required
                    && new.default.is_none()
                    && !old.required
                    && old.default.is_none() =>
            {
                return Err(format!(
                    "ambiguous migration: {name} becomes required without a default"
                ))
            }
            Some(new) if old.kind != new.kind => steps.push((
                name.clone(),
                "promote_integer_to_number".to_owned(),
                "integer values are represented exactly by the target number type".to_owned(),
            )),
            Some(new) if old.default != new.default => {
                if old.default.is_some() && new.default.is_none() && new.required {
                    return Err(format!(
                        "lossy migration: default for required field {name} is removed"
                    ));
                }
                steps.push((
                    name.clone(),
                    "change_default".to_owned(),
                    format!(
                        "default changes from {:?} to {:?}",
                        old.default, new.default
                    ),
                ));
            }
            Some(_) => {}
        }
    }
    for (name, field) in &to.fields {
        if !from.fields.contains_key(name) {
            if field.required && field.default.is_none() {
                return Err(format!(
                    "ambiguous migration: required field {name} has no default"
                ));
            }
            steps.push((
                name.clone(),
                "add_field".to_owned(),
                if field.default.is_some() {
                    "new field is populated from its schema default".into()
                } else {
                    "new optional field is absent".into()
                },
            ));
        }
    }
    steps.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let steps = steps
        .into_iter()
        .enumerate()
        .map(|(i, (path, action, reason))| MigrationStep {
            order: i + 1,
            action,
            path,
            reason,
        })
        .collect();
    Ok(MigrationPlan {
        from_version: from.version.clone(),
        to_version: to.version.clone(),
        steps,
    })
}

pub fn apply_plan(plan: &MigrationPlan, source: &Value, to: &Schema) -> Result<Value, String> {
    let mut result = source
        .as_object()
        .cloned()
        .ok_or("configuration must be an object")?;
    for (name, field) in &to.fields {
        if !result.contains_key(name) {
            if let Some(default) = &field.default {
                result.insert(name.clone(), default.clone());
            }
        }
    }
    for step in &plan.steps {
        match step.action.as_str() {
            "add_field" => {
                if let Some(default) = to.fields.get(&step.path).and_then(|f| f.default.clone()) {
                    result.insert(step.path.clone(), default);
                }
            }
            "change_default" => {}
            "promote_integer_to_number" => {}
            _ => return Err(format!("unsupported plan action {}", step.action)),
        }
    }
    let value = Value::Object(result);
    let issues = validate(to, &value);
    if !issues.is_empty() {
        return Err(
            serde_json::to_string(&issues).unwrap_or_else(|_| "target validation failed".into())
        );
    }
    Ok(value)
}

pub fn canonical_json(value: &Value) -> Result<String, String> {
    fn canonical(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let sorted: BTreeMap<_, _> =
                    map.iter().map(|(k, v)| (k.clone(), canonical(v))).collect();
                let mut out = Map::new();
                for (k, v) in sorted {
                    out.insert(k, v);
                }
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
            _ => value.clone(),
        }
    }
    serde_json::to_string(&canonical(value)).map_err(|e| e.to_string())
}

pub fn number(value: i64) -> Value {
    Value::Number(Number::from(value))
}
