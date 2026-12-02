use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location { pub line: usize, pub column: usize }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub severity: String,
    pub path: String,
    pub method: String,
    pub location: Location,
    pub effective_policy: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation { pub path: String, pub method: String, pub policy: String, pub location: Location }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audit { pub operations: Vec<Operation>, pub findings: Vec<Finding> }

fn loc(source: &str, needle: &str) -> Location {
    if let Some(i) = source.find(needle) {
        let before = &source[..i];
        Location { line: before.bytes().filter(|b| *b == b'\n').count() + 1,
            column: before.rsplit('\n').next().unwrap_or("").chars().count() + 1 }
    } else { Location { line: 1, column: 1 } }
}
fn operation_loc(source: &str, path: &str, explicit: bool, has_global: bool) -> Location {
    if explicit {
        if let Some(start) = source.find(&format!("\"{path}\"")) {
            let tail = &source[start..];
            if let Some(offset) = tail.find("\"security\"") { return loc(source, &tail[..offset + 1]); }
        }
    }
    if has_global { loc(source, "\"security\"") } else { loc(source, &format!("\"{path}\"")) }
}

fn object<'a>(v: &'a Value, key: &str) -> Option<&'a Map<String, Value>> { v.get(key)?.as_object() }
fn resolve<'a>(root: &'a Value, value: &'a Value) -> Result<&'a Value, String> {
    let Some(reference) = value.get("$ref").and_then(Value::as_str) else { return Ok(value) };
    if !reference.starts_with("#/components/") { return Err(format!("unsupported reference {reference:?}; only local components references are supported")); }
    let mut current = root;
    for part in reference.trim_start_matches("#/").split('/') {
        let part = part.replace("~1", "/").replace("~0", "~");
        current = current.get(&part).ok_or_else(|| format!("unresolved reference {reference:?}"))?;
    }
    Ok(current)
}

fn requirement(root: &Value, sec: &Value) -> Result<String, String> {
    let entries = sec.as_array().ok_or("security must be an array")?;
    if entries.is_empty() { return Ok("anonymous".into()); }
    let mut alternatives = Vec::new();
    for entry in entries {
        let schemes = entry.as_object().ok_or("security requirement must be an object")?;
        let mut names = Vec::new();
        for name in schemes.keys() {
            let all = root.get("components").and_then(|c| c.get("securitySchemes")).and_then(Value::as_object).ok_or("missing components.securitySchemes")?;
            let scheme = all.get(name).ok_or_else(|| format!("undefined security scheme {name:?}"))?;
            let scheme = resolve(root, scheme)?;
            if scheme.get("type").and_then(Value::as_str).is_none() { return Err(format!("security scheme {name:?} has no type")); }
            names.push(name.clone());
        }
        names.sort(); alternatives.push(if names.is_empty() { "anonymous".to_owned() } else { names.join(" + ") });
    }
    alternatives.sort(); Ok(alternatives.join(" OR "))
}

fn operations(root: &Value, source: &str) -> Result<Vec<Operation>, String> {
    let doc = root.get("openapi").and_then(Value::as_str).ok_or("missing string openapi version")?;
    if !doc.starts_with("3.") { return Err("only OpenAPI 3.x is supported".into()); }
    let paths = object(root, "paths").ok_or("missing paths object")?;
    let methods = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];
    let mut result = Vec::new();
    let global = root.get("security");
    for (path, item) in paths {
        let item = resolve(root, item)?;
        let map = item.as_object().ok_or_else(|| format!("path item {path:?} must be an object"))?;
        for method in methods {
            let Some(op) = map.get(method) else { continue };
            let op = resolve(root, op)?;
            let (policy, explicit) = match op.get("security") {
                Some(sec) => (requirement(root, sec)?, true),
                None => match global {
                    Some(sec) => (requirement(root, sec)?, false),
                    None => ("undeclared".into(), false),
                }
            };
            let location = operation_loc(source, path, explicit, global.is_some());
            result.push(Operation { path: path.clone(), method: method.into(), policy, location });
        }
    }
    result.sort_by(|a,b| (&a.path,&a.method).cmp(&(&b.path,&b.method)));
    Ok(result)
}

pub fn audit(source: &str) -> Result<Audit, String> {
    let root: Value = serde_json::from_str(source).map_err(|e| format!("invalid JSON OpenAPI document: {e}"))?;
    let ops = operations(&root, source)?;
    let mut findings = Vec::new();
    for op in &ops {
        let (code, severity, message) = match op.policy.as_str() {
            "undeclared" => ("AUTH_UNDECLARED", "warning", "no global or operation security declaration"),
            "anonymous" => ("AUTH_ANONYMOUS", "info", "operation explicitly permits anonymous access"),
            _ => continue,
        };
        findings.push(Finding { code: code.into(), severity: severity.into(), path: op.path.clone(), method: op.method.clone(), location: op.location.clone(), effective_policy: op.policy.clone(), message: message.into() });
    }
    Ok(Audit { operations: ops, findings })
}

pub fn compare(before: &Audit, after: &Audit) -> Vec<Finding> {
    let old: BTreeMap<_,_> = before.operations.iter().map(|o| ((o.path.as_str(),o.method.as_str()),o)).collect();
    let new: BTreeMap<_,_> = after.operations.iter().map(|o| ((o.path.as_str(),o.method.as_str()),o)).collect();
    let mut findings = Vec::new();
    for (key, current) in &new {
        if let Some(previous) = old.get(key) {
            let weakened = previous.policy != current.policy && (current.policy == "anonymous" || current.policy == "undeclared");
            if weakened {
                findings.push(Finding { code: "AUTH_WEAKENED".into(), severity: "error".into(), path: current.path.clone(), method: current.method.clone(), location: current.location.clone(), effective_policy: current.policy.clone(), message: format!("authorization changed from {} to {}", previous.policy, current.policy) });
            }
        }
    }
    findings
}
