use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub pointer: String,
    pub keyword: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Compilation {
    pub contract_version: String,
    pub fingerprint: String,
    pub canonical_contract: Value,
    pub rust: String,
    pub python: String,
}

pub fn compile(input: &Value) -> Result<Compilation, Vec<Diagnostic>> {
    let Some(root) = input.as_object() else {
        return Err(vec![diag("#", "contract", "contract must be an object")]);
    };
    let allowed: BTreeSet<&str> = ["version", "tools"].into_iter().collect();
    if let Some(key) = root.keys().find(|key| !allowed.contains(key.as_str())) {
        return Err(vec![diag(
            "#",
            key,
            format!("unsupported contract field '{key}'"),
        )]);
    }
    let version = root
        .get("version")
        .and_then(Value::as_str)
        .ok_or_else(|| vec![diag("#/version", "version", "version must be a string")])?;
    if version != "1" && version != "1.0" {
        return Err(vec![diag(
            "#/version",
            "version",
            "unsupported contract version; supported versions are 1 and 1.0",
        )]);
    }
    let tools = root
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(|| vec![diag("#/tools", "tools", "tools must be an array")])?;
    let mut names = BTreeSet::new();
    let mut canonical_tools = Vec::new();
    let mut count = 0;
    for (i, tool) in tools.iter().enumerate() {
        let path = format!("#/tools/{i}");
        let Some(object) = tool.as_object() else {
            return Err(vec![diag(&path, "tool", "tool must be an object")]);
        };
        let known: BTreeSet<&str> = ["name", "description", "input", "result"]
            .into_iter()
            .collect();
        if let Some(key) = object.keys().find(|key| !known.contains(key.as_str())) {
            return Err(vec![diag(
                &path,
                key,
                format!("unsupported tool field '{key}'"),
            )]);
        }
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| valid_ident(s))
            .ok_or_else(|| {
                vec![diag(
                    &path,
                    "name",
                    "name must be a non-empty ASCII identifier",
                )]
            })?;
        if !names.insert(name.to_owned()) {
            return Err(vec![diag(&path, "name", "tool names must be unique")]);
        }
        let input_schema = object
            .get("input")
            .ok_or_else(|| vec![diag(&path, "input", "input schema is required")])?;
        let result_schema = object
            .get("result")
            .ok_or_else(|| vec![diag(&path, "result", "result schema is required")])?;
        let input_schema = normalize_schema(input_schema, &format!("{path}/input"), 0, &mut count)?;
        let result_schema =
            normalize_schema(result_schema, &format!("{path}/result"), 0, &mut count)?;
        let mut canonical = Map::new();
        canonical.insert("name".into(), json!(name));
        canonical.insert("input".into(), input_schema);
        canonical.insert("result".into(), result_schema);
        canonical_tools.push(Value::Object(canonical));
    }
    canonical_tools.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let canonical_contract = json!({"version":"1","tools":canonical_tools});
    let bytes = serde_json::to_vec(&canonical_contract).expect("JSON serialization is infallible");
    let fingerprint = format!("sha256:{}", hex(&Sha256::digest(bytes)));
    let rust = render_rust(&canonical_contract);
    let python = render_python(&canonical_contract);
    Ok(Compilation {
        contract_version: "1".into(),
        fingerprint,
        canonical_contract,
        rust,
        python,
    })
}

fn normalize_schema(
    value: &Value,
    path: &str,
    depth: usize,
    count: &mut usize,
) -> Result<Value, Vec<Diagnostic>> {
    *count += 1;
    if depth > MAX_DEPTH || *count > MAX_NODES {
        return Err(vec![diag(
            path,
            "limit",
            "schema exceeds recursion or node limit",
        )]);
    }
    let Some(map) = value.as_object() else {
        return Err(vec![diag(path, "schema", "schema must be an object")]);
    };
    let allowed: BTreeSet<&str> = [
        "type",
        "description",
        "properties",
        "required",
        "items",
        "enum",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
    ]
    .into_iter()
    .collect();
    if let Some(key) = map.keys().find(|key| !allowed.contains(key.as_str())) {
        return Err(vec![diag(
            path,
            key,
            format!("unsupported schema keyword '{key}'"),
        )]);
    }
    let typ = map
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| vec![diag(path, "type", "type is required and must be a string")])?;
    if ![
        "object", "array", "string", "integer", "number", "boolean", "null",
    ]
    .contains(&typ)
    {
        return Err(vec![diag(
            path,
            "type",
            format!("unsupported type '{typ}'"),
        )]);
    }
    let mut out = Map::new();
    out.insert("type".into(), json!(typ));
    if let Some(e) = map.get("enum") {
        let arr = e
            .as_array()
            .ok_or_else(|| vec![diag(path, "enum", "enum must be an array")])?;
        if arr.is_empty() {
            return Err(vec![diag(
                path,
                "enum",
                "enum must contain at least one value",
            )]);
        }
        if arr.iter().any(|v| !value_matches(typ, v)) {
            return Err(vec![diag(
                path,
                "enum",
                "enum values must match the declared type",
            )]);
        }
        let mut values = arr.clone();
        values.sort_by_key(|value| serde_json::to_string(value).unwrap_or_default());
        values.dedup_by(|a, b| serde_json::to_string(a).ok() == serde_json::to_string(b).ok());
        out.insert("enum".into(), Value::Array(values));
    }
    match typ {
        "object" => {
            let props = map
                .get("properties")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    vec![diag(
                        path,
                        "properties",
                        "object properties must be an object",
                    )]
                })?;
            let mut normalized = Map::new();
            for (key, child) in props {
                normalized.insert(
                    key.clone(),
                    normalize_schema(
                        child,
                        &format!("{path}/properties/{}", escape(key)),
                        depth + 1,
                        count,
                    )?,
                );
            }
            let required: Vec<String> = match map.get("required") {
                None => Vec::new(),
                Some(v) => v
                    .as_array()
                    .ok_or_else(|| {
                        vec![diag(
                            path,
                            "required",
                            "required must be an array of property names",
                        )]
                    })?
                    .iter()
                    .map(|v| {
                        v.as_str().map(str::to_owned).ok_or_else(|| {
                            vec![diag(path, "required", "required entries must be strings")]
                        })
                    })
                    .collect::<Result<_, _>>()?,
            };
            let required_set: BTreeSet<_> = required.iter().collect();
            if required_set.len() != required.len()
                || required.iter().any(|key| !props.contains_key(key))
            {
                return Err(vec![diag(
                    path,
                    "required",
                    "required names must be unique declared properties",
                )]);
            }
            out.insert("properties".into(), Value::Object(normalized));
            out.insert(
                "required".into(),
                json!(required_set.into_iter().cloned().collect::<Vec<_>>()),
            );
        }
        "array" => {
            let items = map
                .get("items")
                .ok_or_else(|| vec![diag(path, "items", "array items schema is required")])?;
            out.insert(
                "items".into(),
                normalize_schema(items, &format!("{path}/items"), depth + 1, count)?,
            );
            for key in ["minItems", "maxItems"] {
                if let Some(v) = map.get(key) {
                    if v.as_u64().is_none() {
                        return Err(vec![diag(
                            path,
                            key,
                            "constraint must be a non-negative integer",
                        )]);
                    }
                    out.insert(key.into(), v.clone());
                }
            }
        }
        "integer" | "number" => {
            for key in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
                if let Some(v) = map.get(key) {
                    if !v.is_number() {
                        return Err(vec![diag(path, key, "numeric constraint must be a number")]);
                    }
                    out.insert(key.into(), v.clone());
                }
            }
            let min = map
                .get("exclusiveMinimum")
                .or_else(|| map.get("minimum"))
                .and_then(Value::as_f64);
            let max = map
                .get("exclusiveMaximum")
                .or_else(|| map.get("maximum"))
                .and_then(Value::as_f64);
            if min.zip(max).is_some_and(|(a, b)| a > b) {
                return Err(vec![diag(
                    path,
                    "maximum",
                    "numeric lower bound exceeds upper bound",
                )]);
            }
        }
        "string" => {
            for key in ["minLength", "maxLength"] {
                if let Some(v) = map.get(key) {
                    if v.as_u64().is_none() {
                        return Err(vec![diag(
                            path,
                            key,
                            "constraint must be a non-negative integer",
                        )]);
                    }
                    out.insert(key.into(), v.clone());
                }
            }
        }
        _ => {}
    }
    Ok(Value::Object(out))
}

fn value_matches(typ: &str, v: &Value) -> bool {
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
fn valid_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next()
        .is_some_and(|x| x.is_ascii_alphabetic() || x == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}
fn diag(path: &str, keyword: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        pointer: path.into(),
        keyword: keyword.into(),
        message: message.into(),
    }
}
fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn rust_type(schema: &Value) -> String {
    match schema["type"].as_str().unwrap_or("Value") {
        "string" => "String".into(),
        "integer" => "i64".into(),
        "number" => "f64".into(),
        "boolean" => "bool".into(),
        "null" => "()".into(),
        "array" => format!("Vec<{}>", rust_type(&schema["items"])),
        "object" => "serde_json::Value".into(),
        _ => "serde_json::Value".into(),
    }
}
fn render_rust(contract: &Value) -> String {
    let mut out=String::from("// Generated by tool-call-abi; deterministic output.\nuse serde::{Deserialize, Serialize};\n\n");
    for tool in contract["tools"].as_array().into_iter().flatten() {
        let name = tool["name"].as_str().unwrap_or("tool");
        for (role, key) in [("Args", "input"), ("Result", "result")] {
            out.push_str(&format!(
                "#[derive(Debug, Clone, Serialize, Deserialize)]\npub struct {}{} {{\n",
                pascal(name),
                role
            ));
            if let Some(props) = tool[key]["properties"].as_object() {
                for (field, schema) in props {
                    let required = tool[key]["required"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(field)));
                    let ty = rust_type(schema);
                    if required {
                        out.push_str(&format!(
                            "    #[serde(rename = {:?})]\n    pub {}: {},\n",
                            field,
                            snake(field),
                            ty
                        ));
                    } else {
                        out.push_str(&format!(
                            "    #[serde(rename = {:?}, default, skip_serializing_if = \"Option::is_none\")]\n    pub {}: Option<{}>,\n",
                            field, snake(field), ty
                        ));
                    }
                }
            }
            out.push_str("}\n\n");
        }
    }
    out
}
fn render_python(contract: &Value) -> String {
    let mut out=String::from("# Generated by tool-call-abi; deterministic output.\nfrom dataclasses import dataclass\nfrom typing import Any, Optional\n\n");
    for tool in contract["tools"].as_array().into_iter().flatten() {
        let name = tool["name"].as_str().unwrap_or("tool");
        for (role, key) in [("Args", "input"), ("Result", "result")] {
            out.push_str(&format!(
                "@dataclass(frozen=True)\nclass {}{}:\n",
                pascal(name),
                role
            ));
            if let Some(props) = tool[key]["properties"].as_object() {
                if props.is_empty() {
                    out.push_str("    pass\n");
                }
                let mut fields: Vec<_> = props.iter().collect();
                fields.sort_by(|(a, _), (b, _)| {
                    let is_required = |field: &String| {
                        tool[key]["required"].as_array().is_some_and(|items| {
                            items.iter().any(|v| v.as_str() == Some(field.as_str()))
                        })
                    };
                    is_required(b).cmp(&is_required(a)).then_with(|| a.cmp(b))
                });
                for (field, schema) in fields {
                    let required = tool[key]["required"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(field)));
                    let mut ty = match schema["type"].as_str().unwrap_or("") {
                        "string" => "str",
                        "integer" => "int",
                        "number" => "float",
                        "boolean" => "bool",
                        "array" => "list[Any]",
                        "object" => "dict[str, Any]",
                        "null" => "None",
                        _ => "Any",
                    }
                    .to_owned();
                    if !required {
                        ty = format!("Optional[{ty}]");
                    }
                    if required {
                        out.push_str(&format!("    {}: {}\n", snake(field), ty));
                    } else {
                        out.push_str(&format!("    {}: {} = None\n", snake(field), ty));
                    }
                }
            } else {
                out.push_str("    value: Any\n");
            }
            out.push('\n');
        }
    }
    out
}
fn pascal(s: &str) -> String {
    s.split('_')
        .map(|p| {
            let mut c = p.chars();
            c.next()
                .map(|x| x.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}
fn snake(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert_str(0, "field_");
    }
    const RESERVED: &[&str] = &[
        "as", "break", "class", "continue", "def", "del", "elif", "else", "enum", "except", "exec",
        "false", "finally", "fn", "for", "from", "global", "if", "impl", "import", "in", "is",
        "lambda", "let", "loop", "match", "mod", "move", "mut", "not", "or", "pass", "pub",
        "raise", "return", "self", "static", "struct", "super", "trait", "true", "try", "type",
        "unsafe", "use", "while", "with", "yield",
    ];
    if RESERVED.contains(&out.as_str()) {
        out.insert_str(0, "field_");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lowers_optional_fields_and_stable_fingerprint() {
        let contract = json!({"version":"1.0","tools":[{"name":"lookup","input":{"type":"object","properties":{"id":{"type":"integer","minimum":1},"mode":{"type":"string","enum":["fast","safe"]}},"required":["id"]},"result":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}}]});
        let a = compile(&contract).unwrap();
        let b = compile(&contract).unwrap();
        assert_eq!(a.fingerprint, b.fingerprint);
        assert_eq!(a.rust, b.rust);
        assert!(a.rust.contains("Option<String>"));
        assert!(a.python.contains("Optional[str]"));
    }
    #[test]
    fn rejects_unsupported_and_invalid_contracts_with_paths() {
        let bad = json!({"version":"1","tools":[{"name":"go","input":{"type":"string","pattern":"x"},"result":{"type":"null"}}]});
        let err = compile(&bad).unwrap_err();
        assert_eq!(err[0].keyword, "pattern");
        assert!(err[0].pointer.contains("input"));
    }
}
