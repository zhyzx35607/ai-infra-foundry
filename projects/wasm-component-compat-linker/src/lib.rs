use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_MANIFEST_BYTES: usize = 1_048_576;
pub const MAX_INTERFACES: usize = 10_000;
pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    #[serde(default)]
    pub imports: Vec<Import>,
    #[serde(default)]
    pub exports: Vec<Export>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Import {
    pub interface: String,
    pub function: Function,
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub interface: String,
    pub function: Function,
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    #[serde(default)]
    pub params: Vec<Type>,
    #[serde(default)]
    pub results: Vec<Type>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Type {
    Primitive(String),
    Record {
        record: BTreeMap<String, Type>,
    },
    Variant {
        variant: BTreeMap<String, Option<Box<Type>>>,
    },
    List {
        list: Box<Type>,
    },
    Option {
        option: Box<Type>,
    },
    Resource {
        resource: Resource,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub name: String,
    pub ownership: Ownership,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Ownership {
    Own,
    Borrow,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Diagnostic {
    pub code: String,
    pub import: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub consumer: String,
    pub provider: String,
    pub compatible: bool,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse(data: &[u8]) -> Result<Manifest, String> {
    if data.len() > MAX_MANIFEST_BYTES {
        return Err(format!("manifest exceeds {MAX_MANIFEST_BYTES} bytes"));
    }
    let m: Manifest = serde_json::from_slice(data).map_err(|e| format!("invalid manifest: {e}"))?;
    if m.name.trim().is_empty() {
        return Err("manifest name must not be empty".into());
    }
    if m.imports.len() + m.exports.len() > MAX_INTERFACES {
        return Err(format!("interface count exceeds {MAX_INTERFACES}"));
    }
    let mut ids = BTreeSet::new();
    for i in &m.imports {
        validate_id(&i.interface)?;
        validate_fn(&i.function)?;
        if !ids.insert(i.interface.as_str()) {
            return Err(format!("duplicate import {}", i.interface));
        }
    }
    ids.clear();
    for e in &m.exports {
        validate_id(&e.interface)?;
        validate_fn(&e.function)?;
        if !ids.insert(e.interface.as_str()) {
            return Err(format!("duplicate export {}", e.interface));
        }
    }
    Ok(m)
}
fn validate_id(s: &str) -> Result<(), String> {
    let Some((namespace, version)) = s.rsplit_once('@') else {
        return Err(format!(
            "interface identifier {s:?} must end in @MAJOR.MINOR"
        ));
    };
    let mut v = version.split('.');
    let a = v.next().unwrap_or("");
    let b = v.next().unwrap_or("");
    if namespace.is_empty() || !numeric(a) || !numeric(b) || v.next().is_some() {
        return Err(format!("invalid versioned interface identifier {s:?}"));
    }
    Ok(())
}
fn numeric(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
fn validate_fn(f: &Function) -> Result<(), String> {
    for t in f.params.iter().chain(&f.results) {
        validate_type(t, 0)?
    }
    Ok(())
}
fn validate_type(t: &Type, n: usize) -> Result<(), String> {
    if n > MAX_DEPTH {
        return Err(format!("type nesting exceeds {MAX_DEPTH}"));
    }
    match t {
        Type::Primitive(p)
            if [
                "bool", "u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64", "f32", "f64", "char",
                "string",
            ]
            .contains(&p.as_str()) =>
        {
            Ok(())
        }
        Type::Primitive(p) => Err(format!("unknown primitive {p:?}")),
        Type::Record { record } => {
            for x in record.values() {
                validate_type(x, n + 1)?
            }
            Ok(())
        }
        Type::Variant { variant } => {
            for x in variant.values().flatten() {
                validate_type(x, n + 1)?
            }
            Ok(())
        }
        Type::List { list } => validate_type(list, n + 1),
        Type::Option { option } => validate_type(option, n + 1),
        Type::Resource { resource } if !resource.name.trim().is_empty() => Ok(()),
        Type::Resource { .. } => Err("resource name must not be empty".into()),
    }
}

pub fn link(consumer: &Manifest, provider: &Manifest) -> Report {
    let exports: BTreeMap<_, _> = provider
        .exports
        .iter()
        .map(|e| (e.interface.as_str(), e))
        .collect();
    let mut diagnostics = Vec::new();
    for i in &consumer.imports {
        let label = i.interface.clone();
        match exports.get(i.interface.as_str()) {
            None => diagnostics.push(Diagnostic {
                code: "missing_export".into(),
                import: label,
                message: "provider does not export this versioned interface".into(),
            }),
            Some(e) => {
                let mut errs = Vec::new();
                compare_fn(&i.function, &e.function, "function", &mut errs);
                if !i.capabilities.is_subset(&e.capabilities) {
                    let missing: Vec<_> = i
                        .capabilities
                        .difference(&e.capabilities)
                        .cloned()
                        .collect();
                    errs.push(format!(
                        "provider lacks required capabilities: {}",
                        missing.join(", ")
                    ))
                }
                for msg in errs {
                    let code = if msg.starts_with("provider lacks") {
                        "missing_capability"
                    } else {
                        "incompatible_type"
                    };
                    diagnostics.push(Diagnostic {
                        code: code.into(),
                        import: label.clone(),
                        message: msg,
                    })
                }
            }
        }
    }
    diagnostics.sort();
    Report {
        consumer: consumer.name.clone(),
        provider: provider.name.clone(),
        compatible: diagnostics.is_empty(),
        diagnostics,
    }
}
fn compare_fn(c: &Function, p: &Function, path: &str, out: &mut Vec<String>) {
    if c.params.len() != p.params.len() {
        out.push(format!(
            "{path}: parameter count differs (consumer {}, provider {})",
            c.params.len(),
            p.params.len()
        ))
    }
    for (n, (a, b)) in c.params.iter().zip(&p.params).enumerate() {
        compare_type(a, b, &format!("{path}.param[{n}]"), out)
    }
    if c.results.len() != p.results.len() {
        out.push(format!(
            "{path}: result count differs (consumer {}, provider {})",
            c.results.len(),
            p.results.len()
        ))
    }
    for (n, (a, b)) in c.results.iter().zip(&p.results).enumerate() {
        compare_type(a, b, &format!("{path}.result[{n}]"), out)
    }
}
fn compare_type(c: &Type, p: &Type, path: &str, out: &mut Vec<String>) {
    match (c, p) {
        (Type::Primitive(a), Type::Primitive(b)) if a == b => {}
        (Type::Record { record: a }, Type::Record { record: b }) => {
            for (k, t) in a {
                match b.get(k) {
                    Some(x) => compare_type(t, x, &format!("{path}.{k}"), out),
                    None => out.push(format!("{path}.{k}: provider record field is missing")),
                }
            }
        }
        (Type::Variant { variant: a }, Type::Variant { variant: b }) => {
            for (k, t) in a {
                match (t, b.get(k)) {
                    (Some(t), Some(Some(x))) => compare_type(t, x, &format!("{path}.{k}"), out),
                    (None, Some(None)) => {}
                    _ => out.push(format!(
                        "{path}.{k}: variant case missing or payload shape differs"
                    )),
                }
            }
            for k in b.keys() {
                if !a.contains_key(k) {
                    out.push(format!("{path}.{k}: provider adds a variant case"))
                }
            }
        }
        (Type::List { list: a }, Type::List { list: b }) => compare_type(a, b, path, out),
        (Type::Option { option: a }, Type::Option { option: b }) => compare_type(a, b, path, out),
        (Type::Resource { resource: a }, Type::Resource { resource: b }) => {
            if a.name != b.name {
                out.push(format!(
                    "{path}: resource identity differs ({} vs {})",
                    a.name, b.name
                ))
            }
            if a.ownership != b.ownership {
                out.push(format!(
                    "{path}: resource ownership differs (consumer {:?}, provider {:?})",
                    a.ownership, b.ownership
                ))
            }
        }
        _ => out.push(format!("{path}: type shape differs")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resource_and_missing_diagnostics() {
        let c=parse(br#"{"name":"c","imports":[{"interface":"x:y@1.0","function":{"params":[{"resource":{"name":"file","ownership":"own"}}]}},{"interface":"a:b@2.1","function":{}}]}"#).unwrap();
        let p=parse(br#"{"name":"p","exports":[{"interface":"x:y@1.0","function":{"params":[{"resource":{"name":"file","ownership":"borrow"}}]}}]}"#).unwrap();
        let r = link(&c, &p);
        assert_eq!(r.diagnostics.len(), 2);
        assert_eq!(r.diagnostics[0].code, "incompatible_type");
    }
}
