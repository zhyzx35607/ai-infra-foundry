use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const CANONICALIZATION_VERSION: u32 = 1;
const DOMAIN: &[u8] = b"llm-cache-key\0";

#[derive(Clone, Debug)]
pub struct Rules {
    /// JSON pointers omitted from fingerprint material. Excluding semantic input is unsafe.
    pub exclude: BTreeSet<String>,
    /// Provider metadata fields that participate in identity (e.g. model revision/region).
    pub provider_fields: BTreeSet<String>,
}

impl Default for Rules {
    fn default() -> Self {
        Self { exclude: BTreeSet::new(), provider_fields: ["model_revision".into(), "region".into(), "api_version".into()].into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Safety { pub cacheable: bool, pub reasons: Vec<String> }

#[derive(Clone, Debug)]
pub struct Fingerprint { pub hex: String, pub material: Value, pub safety: Safety }

fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let sorted: Map<String, Value> = m.iter().map(|(k, v)| (k.clone(), canonical(v))).collect();
            Value::Object(sorted)
        }
        Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
        _ => v.clone(),
    }
}

fn pointer_excluded(path: &str, rules: &Rules) -> bool {
    rules.exclude.iter().any(|p| p == path)
}

fn project(v: &Value, path: &str, rules: &Rules) -> Option<Value> {
    if pointer_excluded(path, rules) { return None; }
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, value) in m {
                let child = format!("{}/{}", path, k.replace('~', "~0").replace('/', "~1"));
                if path == "/provider" && !rules.provider_fields.contains(k) { continue; }
                if let Some(value) = project(value, &child, rules) { out.insert(k.clone(), value); }
            }
            Some(Value::Object(out))
        }
        Value::Array(a) => Some(Value::Array(a.iter().enumerate().filter_map(|(i, x)| project(x, &format!("{}/{}", path, i), rules)).collect())),
        _ => Some(v.clone()),
    }
}

fn safety(request: &Value, rules: &Rules) -> Safety {
    let mut reasons = Vec::new();
    let params = request.get("parameters").or_else(|| request.get("generation")).unwrap_or(&Value::Null);
    if params.get("seed").is_none() || params.get("seed") == Some(&Value::Null) {
        reasons.push("generation seed is absent; output may be nondeterministic".into());
    }
    for key in ["user", "user_id", "session_id", "conversation_id"] {
        if request.get(key).is_some() { reasons.push(format!("request contains identity-sensitive field '{key}'")); }
    }
    if let Some(params) = params.as_object() {
        if params.get("stream").and_then(Value::as_bool) == Some(true) { reasons.push("streaming requests are not shared-cache safe".into()); }
        if params.get("n").and_then(Value::as_u64).is_some_and(|n| n > 1) { reasons.push("multiple completions requested".into()); }
    }
    for pointer in &rules.exclude {
        if pointer.starts_with("/messages") || pointer.starts_with("/prompt") || pointer.starts_with("/tools") || pointer.starts_with("/parameters") {
            reasons.push(format!("excluded semantic field '{pointer}' may cause unsafe cache collisions"));
        }
    }
    Safety { cacheable: reasons.is_empty(), reasons }
}

pub fn fingerprint(request: &Value, rules: &Rules) -> Result<Fingerprint, String> {
    if !request.is_object() { return Err("request must be a JSON object".into()); }
    let mut material = Map::new();
    material.insert("canonicalization_version".into(), Value::from(CANONICALIZATION_VERSION));
    let selected = ["prompt", "messages", "tools", "parameters", "generation", "provider"];
    for field in selected {
        if let Some(value) = request.get(field) {
            if let Some(value) = project(value, &format!("/{field}"), rules) { material.insert(field.into(), canonical(&value)); }
        }
    }
    let material = Value::Object(material);
    let bytes = serde_json::to_vec(&material).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    hash.update(DOMAIN);
    hash.update(CANONICALIZATION_VERSION.to_be_bytes());
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
    let hex = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Fingerprint { hex, material, safety: safety(request, rules) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_order_is_irrelevant_but_semantics_and_version_are_bound() {
        let a = json!({"messages":[{"role":"user","content":"hello"}],"parameters":{"temperature":0,"seed":7},"ignored":1});
        let b = json!({"parameters":{"seed":7,"temperature":0},"messages":[{"content":"hello","role":"user"}],"ignored":2});
        assert_eq!(fingerprint(&a, &Rules::default()).unwrap().hex, fingerprint(&b, &Rules::default()).unwrap().hex);
        let c = json!({"messages":[{"role":"user","content":"hello!"}],"parameters":{"temperature":0,"seed":7}});
        assert_ne!(fingerprint(&a, &Rules::default()).unwrap().hex, fingerprint(&c, &Rules::default()).unwrap().hex);
        assert!(fingerprint(&a, &Rules::default()).unwrap().material["canonicalization_version"] == CANONICALIZATION_VERSION);
    }

    #[test]
    fn safety_and_exclusion_are_explicit() {
        let req = json!({"prompt":"x","parameters":{"temperature":0},"user":"alice"});
        let fp = fingerprint(&req, &Rules::default()).unwrap();
        assert!(!fp.safety.cacheable);
        assert!(fp.safety.reasons.iter().any(|r| r.contains("seed")));
        let mut rules = Rules::default(); rules.exclude.insert("/prompt".into());
        let fp = fingerprint(&req, &rules).unwrap();
        assert!(fp.safety.reasons.iter().any(|r| r.contains("excluded semantic field")));
        assert!(fp.material.get("prompt").is_none());
    }
}
