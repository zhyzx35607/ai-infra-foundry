use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 10_000;
const MAX_ENUM_VALUES: usize = 1_024;

#[derive(Debug, Clone, PartialEq)]
pub struct Schema(Value);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Breaking,
    Widening,
    Narrowing,
    Indeterminate,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    OldToNew,
    NewToOld,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub classification: Classification,
    pub direction: Direction,
    pub kind: String,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub changes: Vec<Change>,
    pub old_to_new_compatible: bool,
    pub new_to_old_compatible: bool,
}

impl Schema {
    pub fn parse_str(input: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(input).map_err(|e| format!("invalid JSON: {e}"))?;
        let mut nodes = 0;
        validate(&value, "", 0, &mut nodes)?;
        Ok(Self(value))
    }
    pub fn parse_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse_str(&text)
    }
}

fn pointer(path: &str, segment: &str) -> String {
    format!("{path}/{}", segment.replace('~', "~0").replace('/', "~1"))
}

fn validate(schema: &Value, path: &str, depth: usize, nodes: &mut usize) -> Result<(), String> {
    *nodes += 1;
    if *nodes > MAX_NODES {
        return Err(format!("{path}: schema exceeds {MAX_NODES} nodes"));
    }
    if depth > MAX_DEPTH {
        return Err(format!("{path}: schema exceeds maximum depth {MAX_DEPTH}"));
    }
    let obj = schema
        .as_object()
        .ok_or_else(|| format!("{path}: each schema must be an object"))?;
    for key in obj.keys() {
        if ![
            "type",
            "properties",
            "required",
            "items",
            "enum",
            "additionalProperties",
            "description",
            "title",
        ]
        .contains(&key.as_str())
        {
            return Err(format!(
                "{}: unsupported keyword '{key}'",
                pointer(path, key)
            ));
        }
    }
    let typ = obj.get("type").and_then(Value::as_str).ok_or_else(|| {
        format!(
            "{}: 'type' must be a supported string",
            pointer(path, "type")
        )
    })?;
    if ![
        "object", "array", "string", "integer", "number", "boolean", "null",
    ]
    .contains(&typ)
    {
        return Err(format!(
            "{}: unsupported type '{typ}'",
            pointer(path, "type")
        ));
    }
    if let Some(en) = obj.get("enum") {
        let a = en
            .as_array()
            .ok_or_else(|| format!("{}: enum must be an array", pointer(path, "enum")))?;
        if a.is_empty() || a.len() > MAX_ENUM_VALUES {
            return Err(format!(
                "{}: enum must contain 1 to {MAX_ENUM_VALUES} values",
                pointer(path, "enum")
            ));
        }
        let mut unique = BTreeSet::new();
        for v in a {
            if !unique.insert(canonical(v)) {
                return Err(format!(
                    "{}: enum values must be unique",
                    pointer(path, "enum")
                ));
            }
        }
        if a.iter().any(|v| !matches_type(v, typ)) {
            return Err(format!(
                "{}: enum value does not match type '{typ}'",
                pointer(path, "enum")
            ));
        }
    }
    if typ == "object" {
        let properties = obj
            .get("properties")
            .map(|v| {
                v.as_object().ok_or_else(|| {
                    format!(
                        "{}: properties must be an object",
                        pointer(path, "properties")
                    )
                })
            })
            .transpose()?;
        let mut required = BTreeSet::new();
        if let Some(req) = obj.get("required") {
            let arr = req.as_array().ok_or_else(|| {
                format!("{}: required must be an array", pointer(path, "required"))
            })?;
            for val in arr {
                let name = val.as_str().ok_or_else(|| {
                    format!(
                        "{}: required entries must be strings",
                        pointer(path, "required")
                    )
                })?;
                if !required.insert(name) {
                    return Err(format!(
                        "{}: duplicate required property '{name}'",
                        pointer(path, "required")
                    ));
                }
                if !properties.is_some_and(|p| p.contains_key(name)) {
                    return Err(format!(
                        "{}: required property '{name}' is not declared",
                        pointer(path, "required")
                    ));
                }
            }
        }
        if let Some(props) = properties {
            for (name, child) in props {
                validate(
                    child,
                    &pointer(&pointer(path, "properties"), name),
                    depth + 1,
                    nodes,
                )?;
            }
        }
        if obj
            .get("additionalProperties")
            .is_some_and(|v| v != &Value::Bool(false) && v != &Value::Bool(true))
        {
            return Err(format!(
                "{}: additionalProperties must be boolean",
                pointer(path, "additionalProperties")
            ));
        }
    } else if obj.contains_key("properties")
        || obj.contains_key("required")
        || obj.contains_key("additionalProperties")
    {
        return Err(format!("{path}: object keywords require type 'object'"));
    }
    if typ == "array" {
        let items = obj
            .get("items")
            .ok_or_else(|| format!("{}: array schemas require items", pointer(path, "items")))?;
        validate(items, &pointer(path, "items"), depth + 1, nodes)?;
    } else if obj.contains_key("items") {
        return Err(format!("{path}: items requires type 'array'"));
    }
    Ok(())
}

fn canonical(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}
fn matches_type(v: &Value, typ: &str) -> bool {
    match typ {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        _ => false,
    }
}
fn type_set(s: &Value) -> BTreeSet<&str> {
    let mut set = BTreeSet::new();
    let t = s["type"].as_str().unwrap_or("");
    set.insert(t);
    if t == "integer" {
        set.insert("number");
    }
    set
}
fn enum_set(s: &Value) -> Option<BTreeSet<String>> {
    s.get("enum")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(canonical).collect())
}
fn emit(
    changes: &mut Vec<Change>,
    path: String,
    classification: Classification,
    direction: Direction,
    kind: &str,
    explanation: &str,
) {
    changes.push(Change {
        path,
        classification,
        direction,
        kind: kind.into(),
        explanation: explanation.into(),
    });
}

pub fn compare(old: &Schema, new: &Schema) -> Report {
    let mut changes = Vec::new();
    compare_node(&old.0, &new.0, "", &mut changes);
    changes.sort_by(|a, b| {
        (&a.path, &a.direction, &a.classification, &a.kind).cmp(&(
            &b.path,
            &b.direction,
            &b.classification,
            &b.kind,
        ))
    });
    let old_to_new_compatible = !changes.iter().any(|c| {
        c.direction == Direction::OldToNew && c.classification == Classification::Breaking
    });
    let new_to_old_compatible = !changes.iter().any(|c| {
        c.direction == Direction::NewToOld && c.classification == Classification::Breaking
    });
    Report {
        changes,
        old_to_new_compatible,
        new_to_old_compatible,
    }
}

fn compare_node(old: &Value, new: &Value, path: &str, out: &mut Vec<Change>) {
    if old == new {
        return;
    }
    let old_types = type_set(old);
    let new_types = type_set(new);
    if old_types != new_types {
        if old_types.is_subset(&new_types) {
            emit(
                out,
                path.into(),
                Classification::Widening,
                Direction::OldToNew,
                "type_widened",
                "new schema accepts every value accepted by the old type",
            );
            emit(
                out,
                path.into(),
                Classification::Narrowing,
                Direction::NewToOld,
                "type_widened",
                "old schema rejects values newly accepted by the new type",
            );
        } else if new_types.is_subset(&old_types) {
            emit(
                out,
                path.into(),
                Classification::Breaking,
                Direction::OldToNew,
                "type_narrowed",
                "new schema rejects values accepted by the old type",
            );
            emit(
                out,
                path.into(),
                Classification::Narrowing,
                Direction::NewToOld,
                "type_narrowed",
                "new schema accepts a subset of old values",
            );
        } else {
            emit(
                out,
                path.into(),
                Classification::Breaking,
                Direction::OldToNew,
                "type_changed",
                "new type rejects some old values",
            );
            emit(
                out,
                path.into(),
                Classification::Breaking,
                Direction::NewToOld,
                "type_changed",
                "old type rejects some new values",
            );
        }
    }
    let old_enum = enum_set(old);
    let new_enum = enum_set(new);
    if old_enum != new_enum {
        match (&old_enum, &new_enum) {
            (Some(a), Some(b)) if a.is_subset(b) => {
                emit(
                    out,
                    path.into(),
                    Classification::Widening,
                    Direction::OldToNew,
                    "enum_widened",
                    "new enum adds accepted values",
                );
                emit(
                    out,
                    path.into(),
                    Classification::Narrowing,
                    Direction::NewToOld,
                    "enum_widened",
                    "new enum adds values rejected by the old enum",
                );
            }
            (Some(a), Some(b)) if b.is_subset(a) => {
                emit(
                    out,
                    path.into(),
                    Classification::Breaking,
                    Direction::OldToNew,
                    "enum_narrowed",
                    "new enum removes values accepted by the old enum",
                );
                emit(
                    out,
                    path.into(),
                    Classification::Narrowing,
                    Direction::NewToOld,
                    "enum_narrowed",
                    "new enum accepts fewer values",
                );
            }
            (Some(_), Some(_)) => {
                emit(
                    out,
                    path.into(),
                    Classification::Breaking,
                    Direction::OldToNew,
                    "enum_changed",
                    "new enum removes old values",
                );
                emit(
                    out,
                    path.into(),
                    Classification::Breaking,
                    Direction::NewToOld,
                    "enum_changed",
                    "old enum rejects newly added values",
                );
            }
            (Some(_), None) => emit(
                out,
                path.into(),
                Classification::Widening,
                Direction::OldToNew,
                "enum_removed",
                "removing enum permits additional values",
            ),
            (None, Some(_)) => emit(
                out,
                path.into(),
                Classification::Breaking,
                Direction::OldToNew,
                "enum_added",
                "adding an enum restricts values accepted by the old schema",
            ),
            _ => {}
        }
    }
    if old_types != new_types {
        return;
    }
    if old["type"] == "object" {
        let op = old
            .get("properties")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let np = new
            .get("properties")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let or = string_set(&old["required"]);
        let nr = string_set(&new["required"]);
        for name in nr.difference(&or) {
            emit(
                out,
                pointer(&pointer(path, "properties"), name),
                Classification::Breaking,
                Direction::OldToNew,
                "required_added",
                "new schema requires a property that old instances may omit",
            );
        }
        for name in or.difference(&nr) {
            emit(
                out,
                pointer(&pointer(path, "properties"), name),
                Classification::Widening,
                Direction::OldToNew,
                "required_removed",
                "new schema allows this property to be omitted",
            );
        }
        for name in op.keys().chain(np.keys()).collect::<BTreeSet<_>>() {
            match (op.get(name), np.get(name)) {
                (Some(a), Some(b)) => {
                    compare_node(a, b, &pointer(&pointer(path, "properties"), name), out)
                }
                (Some(_), None)
                    if !new
                        .get("additionalProperties")
                        .unwrap_or(&Value::Bool(true))
                        .as_bool()
                        .unwrap_or(true) =>
                {
                    emit(
                        out,
                        pointer(&pointer(path, "properties"), name),
                        Classification::Breaking,
                        Direction::OldToNew,
                        "property_removed",
                        "new schema rejects an old property",
                    )
                }
                (None, Some(_))
                    if !old
                        .get("additionalProperties")
                        .unwrap_or(&Value::Bool(true))
                        .as_bool()
                        .unwrap_or(true) =>
                {
                    emit(
                        out,
                        pointer(&pointer(path, "properties"), name),
                        Classification::Breaking,
                        Direction::NewToOld,
                        "property_added",
                        "new property is rejected by old schema",
                    )
                }
                _ => {}
            }
        }
        let oa = old
            .get("additionalProperties")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let na = new
            .get("additionalProperties")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if oa != na {
            let classification = if na {
                Classification::Widening
            } else {
                Classification::Breaking
            };
            emit(
                out,
                pointer(path, "additionalProperties"),
                classification.clone(),
                Direction::OldToNew,
                "additional_properties_changed",
                if na {
                    "new schema permits undeclared properties"
                } else {
                    "new schema rejects undeclared properties"
                },
            );
            if !na {
                emit(
                    out,
                    pointer(path, "additionalProperties"),
                    Classification::Breaking,
                    Direction::NewToOld,
                    "additional_properties_changed",
                    "old schema permits undeclared properties rejected by the new schema",
                );
            }
        }
    } else if old["type"] == "array" {
        compare_node(&old["items"], &new["items"], &pointer(path, "items"), out);
    }
}
fn string_set(v: &Value) -> BTreeSet<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

pub fn stable_json(report: &Report) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(report)
}
pub fn render_text(report: &Report) -> String {
    let mut text = format!(
        "Old-to-new compatible: {}\nNew-to-old compatible: {}\n",
        report.old_to_new_compatible, report.new_to_old_compatible
    );
    if report.changes.is_empty() {
        text.push_str("No changes detected.\n");
    }
    for c in &report.changes {
        text.push_str(&format!(
            "{:?} {:?} {} [{}] {}\n",
            c.classification,
            c.direction,
            if c.path.is_empty() { "/" } else { &c.path },
            c.kind,
            c.explanation
        ));
    }
    text
}

pub fn severity_exits(report: &Report, threshold: &str) -> bool {
    let threshold = match threshold {
        "breaking" => 0,
        "widening" => 1,
        "narrowing" => 2,
        "indeterminate" => 3,
        _ => usize::MAX,
    };
    report.changes.iter().any(|c| match c.classification { Classification::Breaking=>0,Classification::Widening=>1,Classification::Narrowing=>2,Classification::Indeterminate=>3 } <= threshold)
}

pub fn compare_files(old: impl AsRef<Path>, new: impl AsRef<Path>) -> Result<Report, String> {
    let a = Schema::parse_file(old)?;
    let b = Schema::parse_file(new)?;
    Ok(compare(&a, &b))
}
