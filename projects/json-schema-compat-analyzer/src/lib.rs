//! Bounded structural JSON Schema comparison.
//!
//! This deliberately models a useful subset of JSON Schema. Unsupported
//! keywords are retained as diagnostics and make affected comparisons
//! indeterminate instead of being silently treated as semantics-free.

use serde::Serialize;
use serde_json::{Number, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_SCHEMA_DEPTH: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Request,
    Response,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Breaking,
    Widening,
    Narrowing,
    Indeterminate,
}

impl Classification {
    fn from_constraint_change(tightened: bool, direction: Direction) -> Self {
        let breaks = match direction {
            Direction::Request => tightened,
            Direction::Response => !tightened,
        };
        if breaks {
            Self::Breaking
        } else if tightened {
            Self::Narrowing
        } else {
            Self::Widening
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub path: String,
    pub keyword: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    root: Node,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Node {
    types: Option<BTreeSet<String>>,
    required: BTreeSet<String>,
    properties: BTreeMap<String, Node>,
    enum_values: Option<Vec<Value>>,
    minimum: Option<Number>,
    maximum: Option<Number>,
    exclusive_minimum: Option<Number>,
    exclusive_maximum: Option<Number>,
    additional_properties: Option<bool>,
    unsupported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub path: String,
    pub classification: Classification,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Comparison {
    pub direction: Direction,
    pub findings: Vec<Finding>,
}

impl Schema {
    /// Parse a schema value. `$ref` is never resolved, and recursion is capped
    /// at [`MAX_SCHEMA_DEPTH`]. Invalid schema shapes return an error.
    pub fn parse(value: &Value) -> Result<Self, String> {
        let mut diagnostics = Vec::new();
        let root = parse_node(value, "$", 0, &mut diagnostics)?;
        Ok(Self { root, diagnostics })
    }
}

fn parse_node(
    value: &Value,
    path: &str,
    depth: usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Node, String> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(format!(
            "schema nesting exceeds maximum depth {MAX_SCHEMA_DEPTH} at {path}"
        ));
    }
    if value.is_boolean() {
        if value == &Value::Bool(false) {
            diagnostics.push(Diagnostic {
                path: path.to_owned(),
                keyword: "false-schema".into(),
                message: "false schema is unsupported and treated as indeterminate".into(),
            });
            return Ok(Node {
                unsupported: true,
                ..Node::default()
            });
        }
        return Ok(Node::default());
    }
    let object = value
        .as_object()
        .ok_or_else(|| format!("schema at {path} must be an object or boolean"))?;
    let mut node = Node::default();

    if object.contains_key("$ref")
        || object.contains_key("$dynamicRef")
        || object.contains_key("$recursiveRef")
    {
        for keyword in ["$ref", "$dynamicRef", "$recursiveRef"] {
            if object.contains_key(keyword) {
                add_unsupported(
                    &mut node,
                    diagnostics,
                    path,
                    keyword,
                    "reference resolution is disabled",
                );
            }
        }
    }
    if let Some(kind) = object.get("type") {
        let kinds: Vec<&str> = if let Some(s) = kind.as_str() {
            vec![s]
        } else if let Some(array) = kind.as_array() {
            array
                .iter()
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| format!("type entries at {path} must be strings"))
                })
                .collect::<Result<_, _>>()?
        } else {
            return Err(format!(
                "type at {path} must be a string or array of strings"
            ));
        };
        let mut parsed = BTreeSet::new();
        for name in kinds {
            if ![
                "null", "boolean", "object", "array", "number", "integer", "string",
            ]
            .contains(&name)
            {
                return Err(format!("unknown JSON Schema type {name:?} at {path}"));
            }
            parsed.insert(name.to_owned());
        }
        node.types = Some(parsed);
    }
    if let Some(required) = object.get("required") {
        let values = required
            .as_array()
            .ok_or_else(|| format!("required at {path} must be an array"))?;
        for value in values {
            let name = value
                .as_str()
                .ok_or_else(|| format!("required entries at {path} must be strings"))?;
            node.required.insert(name.to_owned());
        }
    }
    if let Some(properties) = object.get("properties") {
        let properties = properties
            .as_object()
            .ok_or_else(|| format!("properties at {path} must be an object"))?;
        for (name, child) in properties {
            let child_path = format!("{path}/properties/{}", escape_pointer(name));
            node.properties.insert(
                name.clone(),
                parse_node(child, &child_path, depth + 1, diagnostics)?,
            );
        }
    }
    if let Some(values) = object.get("enum") {
        let values = values
            .as_array()
            .ok_or_else(|| format!("enum at {path} must be an array"))?;
        node.enum_values = Some(values.clone());
    }
    for (keyword, slot) in [
        ("minimum", &mut node.minimum),
        ("maximum", &mut node.maximum),
        ("exclusiveMinimum", &mut node.exclusive_minimum),
        ("exclusiveMaximum", &mut node.exclusive_maximum),
    ] {
        if let Some(value) = object.get(keyword) {
            *slot = Some(
                value
                    .as_number()
                    .ok_or_else(|| format!("{keyword} at {path} must be a number"))?
                    .clone(),
            );
        }
    }
    if let Some(additional) = object.get("additionalProperties") {
        if let Some(value) = additional.as_bool() {
            node.additional_properties = Some(value);
        } else {
            add_unsupported(
                &mut node,
                diagnostics,
                path,
                "additionalProperties",
                "schema-valued additionalProperties is unsupported",
            );
        }
    }

    const SUPPORTED: &[&str] = &[
        "$schema",
        "$id",
        "$anchor",
        "$comment",
        "title",
        "description",
        "default",
        "examples",
        "deprecated",
        "type",
        "required",
        "properties",
        "enum",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "additionalProperties",
        "$ref",
        "$dynamicRef",
        "$recursiveRef",
    ];
    for keyword in object
        .keys()
        .filter(|key| !SUPPORTED.contains(&key.as_str()))
    {
        add_unsupported(
            &mut node,
            diagnostics,
            path,
            keyword,
            "keyword is outside the analyzer's supported subset",
        );
    }
    Ok(node)
}

fn add_unsupported(
    node: &mut Node,
    diagnostics: &mut Vec<Diagnostic>,
    path: &str,
    keyword: &str,
    message: &str,
) {
    node.unsupported = true;
    diagnostics.push(Diagnostic {
        path: path.to_owned(),
        keyword: keyword.to_owned(),
        message: message.to_owned(),
    });
}

fn escape_pointer(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

/// Compare schema acceptance constraints for one data-flow direction.
pub fn compare(old: &Schema, new: &Schema, direction: Direction) -> Comparison {
    let mut findings = Vec::new();
    compare_node(&old.root, &new.root, "$", direction, &mut findings);
    findings.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.classification.cmp(&b.classification))
            .then(a.message.cmp(&b.message))
    });
    Comparison {
        direction,
        findings,
    }
}

fn push(
    findings: &mut Vec<Finding>,
    path: &str,
    class: Classification,
    message: impl Into<String>,
) {
    findings.push(Finding {
        path: path.to_owned(),
        classification: class,
        message: message.into(),
    });
}

fn compare_node(
    old: &Node,
    new: &Node,
    path: &str,
    direction: Direction,
    findings: &mut Vec<Finding>,
) {
    if old.unsupported || new.unsupported {
        push(
            findings,
            path,
            Classification::Indeterminate,
            "comparison includes unsupported schema semantics",
        );
    }
    if old.types != new.types && (old.types.is_some() || new.types.is_some()) {
        if let (Some(before), Some(after)) = (&old.types, &new.types) {
            if before != after {
                // A type-set shrink tightens the accepted value set.
                let tightened = after.is_subset(before);
                let class = if after.is_subset(before) || before.is_subset(after) {
                    Classification::from_constraint_change(tightened, direction)
                } else {
                    Classification::Indeterminate
                };
                push(
                    findings,
                    &format!("{path}/type"),
                    class,
                    format!("type set changed from {before:?} to {after:?}"),
                );
            }
        } else {
            let tightened = new.types.is_some();
            push(
                findings,
                &format!("{path}/type"),
                Classification::from_constraint_change(tightened, direction),
                "type constraint added or removed",
            );
        }
    }

    let required_names: BTreeSet<_> = old.required.union(&new.required).cloned().collect();
    for name in required_names {
        if old.required.contains(&name) != new.required.contains(&name) {
            let added = new.required.contains(&name);
            let class = Classification::from_constraint_change(added, direction);
            push(
                findings,
                &format!("{path}/required/{}", escape_pointer(&name)),
                class,
                if added {
                    "property became required"
                } else {
                    "property is no longer required"
                },
            );
        }
    }
    if old.enum_values != new.enum_values
        && (old.enum_values.is_some() || new.enum_values.is_some())
    {
        let class = match (&old.enum_values, &new.enum_values) {
            (Some(before), Some(after)) if after.iter().all(|v| before.contains(v)) => {
                Classification::from_constraint_change(true, direction)
            }
            (Some(before), Some(after)) if before.iter().all(|v| after.contains(v)) => {
                Classification::from_constraint_change(false, direction)
            }
            (Some(_), Some(_)) => Classification::Indeterminate,
            (None, Some(_)) => Classification::from_constraint_change(true, direction),
            (Some(_), None) => Classification::from_constraint_change(false, direction),
            (None, None) => unreachable!(),
        };
        push(
            findings,
            &format!("{path}/enum"),
            class,
            "enum value set changed",
        );
    }
    compare_bounds(old, new, path, direction, findings);
    if old.additional_properties != new.additional_properties
        && (old.additional_properties.is_some() || new.additional_properties.is_some())
    {
        let tightening = new.additional_properties == Some(false);
        let class = Classification::from_constraint_change(tightening, direction);
        push(
            findings,
            &format!("{path}/additionalProperties"),
            class,
            "additional property policy changed",
        );
    }
    let names: BTreeSet<_> = old
        .properties
        .keys()
        .chain(new.properties.keys())
        .cloned()
        .collect();
    for name in names {
        let child_path = format!("{path}/properties/{}", escape_pointer(&name));
        match (old.properties.get(&name), new.properties.get(&name)) {
            (Some(before), Some(after)) => {
                compare_node(before, after, &child_path, direction, findings)
            }
            (None, Some(_)) => push(
                findings,
                &child_path,
                Classification::from_constraint_change(true, direction),
                "property schema added",
            ),
            (Some(_), None) => push(
                findings,
                &child_path,
                Classification::from_constraint_change(false, direction),
                "property schema removed",
            ),
            (None, None) => unreachable!(),
        }
    }
}

fn number_value(value: &Option<Number>) -> Option<f64> {
    value.as_ref().and_then(Number::as_f64)
}

fn compare_bounds(
    old: &Node,
    new: &Node,
    path: &str,
    direction: Direction,
    findings: &mut Vec<Finding>,
) {
    for (name, before, after, lower) in [
        (
            "minimum",
            number_value(&old.minimum),
            number_value(&new.minimum),
            true,
        ),
        (
            "exclusiveMinimum",
            number_value(&old.exclusive_minimum),
            number_value(&new.exclusive_minimum),
            true,
        ),
        (
            "maximum",
            number_value(&old.maximum),
            number_value(&new.maximum),
            false,
        ),
        (
            "exclusiveMaximum",
            number_value(&old.exclusive_maximum),
            number_value(&new.exclusive_maximum),
            false,
        ),
    ] {
        if before != after {
            let tightening = match (before, after, lower) {
                (_, None, _) => false,
                (None, Some(_), _) => true,
                (Some(a), Some(b), true) => b > a,
                (Some(a), Some(b), false) => b < a,
            };
            push(
                findings,
                &format!("{path}/{name}"),
                Classification::from_constraint_change(tightening, direction),
                format!("{name} changed from {before:?} to {after:?}"),
            );
        }
    }
}
