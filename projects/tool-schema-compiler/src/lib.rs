use serde::{Deserialize, Serialize};
use serde_json::Value;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    pub pointer: String,
    pub keyword: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct Plan { node: Node }

#[derive(Debug, Clone)]
enum Node {
    String { min: Option<usize>, max: Option<usize>, pattern: Option<Regex>, values: Option<Vec<Value>> },
    Number { integer: bool, min: Option<(f64, bool)>, max: Option<(f64, bool)>, values: Option<Vec<Value>> },
    Boolean { values: Option<Vec<Value>> },
    Null,
    Array { items: Box<Node>, min: Option<usize>, max: Option<usize> },
    Object { properties: BTreeMap<String, Node>, required: BTreeSet<String>, additional: bool },
}

impl Plan {
    pub fn compile(schema: &Value) -> Result<Self, Vec<Diagnostic>> {
        let mut active = Vec::new();
        compile_node(schema, Some(schema), &mut active, "#").map(|node| Self { node })
    }

    pub fn validate(&self, value: &Value) -> Vec<Diagnostic> {
        let mut errors = Vec::new();
        validate_node(&self.node, value, "", &mut errors);
        errors
    }
}

fn diag(path: &str, keyword: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic { pointer: path.to_owned(), keyword: keyword.to_owned(), message: message.into() }
}

fn compile_node(schema: &Value, defs: Option<&Value>, active: &mut Vec<String>, path: &str) -> Result<Node, Vec<Diagnostic>> {
    let Some(map) = schema.as_object() else { return Err(vec![diag(path, "schema", "schema must be an object")]); };
    const SUPPORTED: &[&str] = &["$defs", "definitions", "$ref", "type", "properties", "required", "additionalProperties", "items", "enum", "minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum", "minLength", "maxLength", "pattern", "minItems", "maxItems"];
    if let Some(key) = map.keys().find(|key| !SUPPORTED.contains(&key.as_str())) {
        return Err(vec![diag(path, key, format!("unsupported schema keyword '{key}'"))]);
    }
    if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
        if active.iter().any(|entry| entry == reference) { return Err(vec![diag(path, "$ref", format!("cyclic reference '{reference}'"))]); }
        let key = reference.strip_prefix("#/$defs/").or_else(|| reference.strip_prefix("#/definitions/")).ok_or_else(|| vec![diag(path, "$ref", "only local definition references are supported")])?;
        let target = defs.and_then(|d| d.get(key)).ok_or_else(|| vec![diag(path, "$ref", format!("unresolved reference '{reference}'"))])?;
        active.push(reference.to_owned());
        let result = compile_node(target, defs, active, path);
        active.pop();
        return result;
    }
    let typ = map.get("type").and_then(Value::as_str).unwrap_or("object");
    for key in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
        if map.get(key).is_some_and(|value| !value.is_number()) { return Err(vec![diag(path, key, format!("{key} must be numeric"))]); }
    }
    for key in ["minLength", "maxLength", "minItems", "maxItems"] {
        if map.get(key).is_some_and(|value| value.as_u64().is_none()) { return Err(vec![diag(path, key, format!("{key} must be a non-negative integer"))]); }
    }
    if let (Some(min), Some(max)) = (map.get("minimum").and_then(Value::as_f64), map.get("maximum").and_then(Value::as_f64)) {
        if min > max { return Err(vec![diag(path, "maximum", "maximum must be greater than or equal to minimum")]); }
    }
    let values = map.get("enum").map(|v| v.as_array().cloned().ok_or_else(|| vec![diag(path, "enum", "enum must be an array")])).transpose()?;
    let bound = |key: &str| map.get(key).and_then(Value::as_f64);
    let node = match typ {
        "object" => {
            let mut properties = BTreeMap::new();
            if let Some(props) = map.get("properties") {
                let entries = props.as_object().ok_or_else(|| vec![diag(path, "properties", "properties must be an object")])?;
                for (name, child) in entries { properties.insert(name.clone(), compile_node(child, defs, active, path)?); }
            }
            let required = map.get("required").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
            let additional = map.get("additionalProperties").and_then(Value::as_bool).unwrap_or(true);
            Node::Object { properties, required, additional }
        }
        "array" => {
            let items = map.get("items").ok_or_else(|| vec![diag(path, "items", "array schemas require items")])?;
            Node::Array { items: Box::new(compile_node(items, defs, active, path)?), min: map.get("minItems").and_then(Value::as_u64).map(|v| v as usize), max: map.get("maxItems").and_then(Value::as_u64).map(|v| v as usize) }
        }
        "string" => {
            let pattern = map.get("pattern").and_then(Value::as_str).map(|pattern| Regex::new(pattern).map_err(|error| vec![diag(path, "pattern", format!("invalid pattern: {error}"))])).transpose()?;
            Node::String { min: map.get("minLength").and_then(Value::as_u64).map(|v| v as usize), max: map.get("maxLength").and_then(Value::as_u64).map(|v| v as usize), pattern, values }
        }
        "integer" | "number" => {
            let minimum = bound("minimum");
            let maximum = bound("maximum");
            let exclusive_minimum = map.get("exclusiveMinimum").and_then(Value::as_f64);
            let exclusive_maximum = map.get("exclusiveMaximum").and_then(Value::as_f64);
            let min = exclusive_minimum.map(|value| (value, true)).or_else(|| minimum.map(|value| (value, false)));
            let max = exclusive_maximum.map(|value| (value, true)).or_else(|| maximum.map(|value| (value, false)));
            Node::Number { integer: typ == "integer", min, max, values }
        }
        "boolean" => Node::Boolean { values },
        "null" => Node::Null,
        _ => return Err(vec![diag(path, "type", format!("unsupported type '{typ}'"))]),
    };
    Ok(node)
}

fn child_pointer(path: &str, part: &str) -> String { format!("{path}/{}", part.replace('~', "~0").replace('/', "~1")) }

fn validate_node(node: &Node, value: &Value, path: &str, errors: &mut Vec<Diagnostic>) {
    let type_error = |expected: &str| diag(path, "type", format!("expected {expected}"));
    match node {
        Node::Null => if !value.is_null() { errors.push(type_error("null")); },
        Node::Boolean { values } => { if !value.is_boolean() { errors.push(type_error("boolean")); } else if values.as_ref().is_some_and(|v| !v.contains(value)) { errors.push(diag(path, "enum", "value is not an allowed enum member")); } },
        Node::Number { integer, min, max, values } => {
            let number = value.as_f64();
            if number.is_none() || (*integer && value.as_i64().is_none() && value.as_u64().is_none()) { errors.push(type_error(if *integer { "integer" } else { "number" })); return; }
            let number = number.unwrap_or_default();
            if min.is_some_and(|(bound, exclusive)| if exclusive { number <= bound } else { number < bound }) { errors.push(diag(path, "minimum", format!("number must be greater than {}{}", if min.is_some_and(|entry| entry.1) { "" } else { "or equal to " }, min.map_or(0.0, |entry| entry.0)))); }
            if max.is_some_and(|(bound, exclusive)| if exclusive { number >= bound } else { number > bound }) { errors.push(diag(path, "maximum", format!("number must be less than {}{}", if max.is_some_and(|entry| entry.1) { "" } else { "or equal to " }, max.map_or(0.0, |entry| entry.0)))); }
            if values.as_ref().is_some_and(|v| !v.contains(value)) { errors.push(diag(path, "enum", "value is not an allowed enum member")); }
        }
        Node::String { min, max, pattern, values } => {
            let Some(text) = value.as_str() else { errors.push(type_error("string")); return; };
            let length = text.chars().count();
            if min.is_some_and(|bound| length < bound) { errors.push(diag(path, "minLength", "string is shorter than minLength")); }
            if max.is_some_and(|bound| length > bound) { errors.push(diag(path, "maxLength", "string exceeds maxLength")); }
            if let Some(pattern) = pattern { if !pattern.is_match(text) { errors.push(diag(path, "pattern", "string does not match the required pattern")); } }
            if values.as_ref().is_some_and(|v| !v.contains(value)) { errors.push(diag(path, "enum", "value is not an allowed enum member")); }
        }
        Node::Array { items, min, max } => {
            let Some(array) = value.as_array() else { errors.push(type_error("array")); return; };
            if min.is_some_and(|bound| array.len() < bound) { errors.push(diag(path, "minItems", "array has fewer than minItems")); }
            if max.is_some_and(|bound| array.len() > bound) { errors.push(diag(path, "maxItems", "array exceeds maxItems")); }
            for (index, item) in array.iter().enumerate() { validate_node(items, item, &child_pointer(path, &index.to_string()), errors); }
        }
        Node::Object { properties, required, additional } => {
            let Some(object) = value.as_object() else { errors.push(type_error("object")); return; };
            for key in required { if !object.contains_key(key) { errors.push(diag(&child_pointer(path, key), "required", "required property is missing")); } }
            for (key, item) in object { match properties.get(key) { Some(child) => validate_node(child, item, &child_pointer(path, key), errors), None if !additional => errors.push(diag(&child_pointer(path, key), "additionalProperties", "additional property is not allowed")), _ => {} } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compiles_nested_contract_and_reports_stable_pointers() {
        let schema = json!({"type":"object","properties":{"user":{"type":"object","properties":{"id":{"type":"integer","minimum":1}},"required":["id"]},"tags":{"type":"array","items":{"type":"string","minLength":2}}},"required":["user"]});
        let plan = Plan::compile(&schema).unwrap();
        let errors = plan.validate(&json!({"user":{"id":"bad"},"tags":["x"]}));
        assert_eq!(errors.iter().map(|e| e.pointer.as_str()).collect::<Vec<_>>(), vec!["/tags/0", "/user/id"]);
    }

    #[test]
    fn rejects_unsupported_keywords_and_recursive_definitions() {
        assert_eq!(Plan::compile(&json!({"type":"string","oneOf":[]})).unwrap_err()[0].keyword, "oneOf");
        let cyclic = json!({"$defs":{"node":{"$ref":"#/$defs/node"}},"$ref":"#/$defs/node"});
        assert_eq!(Plan::compile(&cyclic).unwrap_err()[0].keyword, "$ref");
    }
}
