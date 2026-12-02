use clap::Parser;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(about = "Compare bounded WebAssembly component interface manifests")]
struct Args {
    producer: PathBuf,
    consumer: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    version: String,
    interfaces: Vec<Interface>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Interface {
    name: String,
    imports: Vec<Function>,
    exports: Vec<Function>,
    capabilities: Vec<String>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Function {
    name: String,
    params: Vec<Parameter>,
    results: Vec<Type>,
    capabilities: Vec<String>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Parameter {
    name: String,
    ty: Type,
}
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Type {
    Bool,
    U8,
    U16,
    U32,
    U64,
    S8,
    S16,
    S32,
    S64,
    F32,
    F64,
    String,
    List {
        element: Box<Type>,
    },
    Record {
        fields: BTreeMap<String, Type>,
    },
    Variant {
        cases: BTreeMap<String, Option<Type>>,
    },
    Resource {
        name: String,
        ownership: Ownership,
    },
}
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Ownership {
    Owned,
    Borrowed,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct Report {
    schema_version: u32,
    compatible: bool,
    producer_version: String,
    consumer_version: String,
    links: Vec<Link>,
    blockers: Vec<Blocker>,
    adapters: Vec<Adapter>,
}
#[derive(Debug, Serialize, PartialEq, Eq)]
struct Link {
    interface: String,
    function: String,
}
#[derive(Debug, Serialize, PartialEq, Eq)]
struct Blocker {
    category: String,
    interface: String,
    function: String,
    detail: String,
}
#[derive(Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct Adapter {
    interface: String,
    function: String,
    kind: String,
    detail: String,
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:".contains(&b))
}

fn check_type(ty: &Type, depth: usize) -> Result<(), String> {
    if depth > 16 {
        return Err("type nesting exceeds 16".into());
    }
    match ty {
        Type::List { element } => check_type(element, depth + 1)?,
        Type::Record { fields } => {
            if fields.len() > 128 {
                return Err("record exceeds 128 fields".into());
            }
            for (n, t) in fields {
                if !valid_name(n) {
                    return Err("invalid record field name".into());
                }
                check_type(t, depth + 1)?;
            }
        }
        Type::Variant { cases } => {
            if cases.is_empty() || cases.len() > 128 {
                return Err("variant must contain 1..=128 cases".into());
            }
            for (n, t) in cases {
                if !valid_name(n) {
                    return Err("invalid variant case name".into());
                }
                if let Some(t) = t {
                    check_type(t, depth + 1)?;
                }
            }
        }
        Type::Resource { name, .. } if !valid_name(name) => {
            return Err("invalid resource name".into())
        }
        _ => {}
    }
    Ok(())
}
fn validate(m: &Manifest) -> Result<(), String> {
    if m.schema_version != 1 {
        return Err("schema_version must be 1".into());
    }
    if !valid_name(&m.version) || m.interfaces.is_empty() || m.interfaces.len() > 256 {
        return Err(
            "version must be a bounded identifier and interfaces must contain 1..=256 entries"
                .into(),
        );
    }
    let mut seen = BTreeSet::new();
    for i in &m.interfaces {
        if !valid_name(&i.name)
            || !seen.insert(&i.name)
            || i.imports.len() > 1024
            || i.exports.len() > 1024
            || i.capabilities.len() > 256
        {
            return Err("invalid, duplicate, or oversized interface".into());
        }
        let mut functions = BTreeSet::new();
        for f in i.imports.iter().chain(&i.exports) {
            if !valid_name(&f.name)
                || !functions.insert(&f.name)
                || f.params.len() > 64
                || f.results.len() > 16
                || f.capabilities.len() > 256
            {
                return Err(format!("invalid or duplicate function in {}", i.name));
            }
            let mut params = BTreeSet::new();
            for p in &f.params {
                if !valid_name(&p.name) || !params.insert(&p.name) {
                    return Err(format!("invalid parameter in {}", f.name));
                }
                check_type(&p.ty, 0)?;
            }
            for t in &f.results {
                check_type(t, 0)?;
            }
            if f.capabilities.iter().any(|c| !valid_name(c)) {
                return Err("invalid capability".into());
            }
        }
        if i.capabilities.iter().any(|c| !valid_name(c)) {
            return Err("invalid capability".into());
        }
    }
    Ok(())
}

// `subtype(a, b)` means every value accepted by a is accepted by b.
fn subtype(a: &Type, b: &Type) -> bool {
    match (a, b) {
        (Type::List { element: x }, Type::List { element: y }) => subtype(x, y),
        (Type::Record { fields: x }, Type::Record { fields: y }) => y
            .iter()
            .all(|(n, t)| x.get(n).is_some_and(|u| subtype(u, t))),
        (Type::Variant { cases: x }, Type::Variant { cases: y }) => x.iter().all(|(n, t)| {
            y.get(n).is_some_and(|u| match (t, u) {
                (None, None) => true,
                (Some(a), Some(b)) => subtype(a, b),
                _ => false,
            })
        }),
        (
            Type::Resource {
                name: x,
                ownership: xo,
            },
            Type::Resource {
                name: y,
                ownership: yo,
            },
        ) => x == y && xo == yo,
        _ => a == b,
    }
}
fn compare(p: &Manifest, c: &Manifest) -> Report {
    let mut report = Report {
        schema_version: 1,
        compatible: true,
        producer_version: p.version.clone(),
        consumer_version: c.version.clone(),
        links: vec![],
        blockers: vec![],
        adapters: vec![],
    };
    let producer: BTreeMap<_, _> = p.interfaces.iter().map(|i| (&i.name, i)).collect();
    for ci in &c.interfaces {
        let Some(pi) = producer.get(&ci.name) else {
            for f in &ci.imports {
                report.blockers.push(Blocker {
                    category: "missing_import".into(),
                    interface: ci.name.clone(),
                    function: f.name.clone(),
                    detail: "producer does not expose this interface".into(),
                });
            }
            continue;
        };
        let exports: BTreeMap<_, _> = pi.exports.iter().map(|f| (&f.name, f)).collect();
        let provider_caps: BTreeSet<_> = pi
            .capabilities
            .iter()
            .chain(pi.exports.iter().flat_map(|f| f.capabilities.iter()))
            .collect();
        for f in &ci.imports {
            let Some(ef) = exports.get(&f.name) else {
                report.blockers.push(Blocker {
                    category: "missing_import".into(),
                    interface: ci.name.clone(),
                    function: f.name.clone(),
                    detail: "no matching producer export".into(),
                });
                continue;
            };
            let mut reasons = Vec::new();
            if f.params.len() != ef.params.len() || f.results.len() != ef.results.len() {
                reasons.push("function arity differs".to_string());
            } else {
                for (consumer, producer) in f.params.iter().zip(&ef.params) {
                    if !subtype(&consumer.ty, &producer.ty) {
                        if resource_ownership_mismatch(&consumer.ty, &producer.ty) {
                            reasons.push(format!(
                                "resource ownership mismatch for parameter {}",
                                consumer.name
                            ));
                        } else {
                            reasons.push(format!(
                                "parameter {} is structurally incompatible",
                                consumer.name
                            ));
                        }
                    } else if let (
                        Type::Record { fields: supplied },
                        Type::Record { fields: accepted },
                    ) = (&consumer.ty, &producer.ty)
                    {
                        if supplied.len() > accepted.len() {
                            report.adapters.push(Adapter {
                                interface: ci.name.clone(),
                                function: f.name.clone(),
                                kind: "record_projection".into(),
                                detail: format!(
                                    "project parameter {} to provider fields",
                                    consumer.name
                                ),
                            });
                        }
                    }
                }
                for (n, (provided, expected)) in ef.results.iter().zip(&f.results).enumerate() {
                    if !subtype(provided, expected) {
                        if resource_ownership_mismatch(provided, expected) {
                            reasons.push(format!("resource ownership mismatch for result {n}"));
                        } else {
                            reasons.push(format!("result {n} is structurally incompatible"));
                        }
                    } else if let (
                        Type::Record { fields: supplied },
                        Type::Record { fields: accepted },
                    ) = (provided, expected)
                    {
                        if supplied.len() > accepted.len() {
                            report.adapters.push(Adapter {
                                interface: ci.name.clone(),
                                function: f.name.clone(),
                                kind: "record_projection".into(),
                                detail: format!("project result {n} to consumer fields"),
                            });
                        }
                    }
                }
            }
            for cap in &f.capabilities {
                if !provider_caps.contains(cap) {
                    reasons.push(format!("missing capability {cap}"));
                }
            }
            if reasons.is_empty() {
                report.links.push(Link {
                    interface: ci.name.clone(),
                    function: f.name.clone(),
                });
            } else {
                for reason in reasons {
                    let category = if reason.starts_with("missing capability") {
                        "missing_capability"
                    } else if reason.contains("ownership mismatch") {
                        "ownership_mismatch"
                    } else {
                        "type_mismatch"
                    };
                    report.blockers.push(Blocker {
                        category: category.into(),
                        interface: ci.name.clone(),
                        function: f.name.clone(),
                        detail: reason,
                    });
                }
            }
        }
        for cap in &ci.capabilities {
            if !provider_caps.contains(cap) {
                report.blockers.push(Blocker {
                    category: "missing_capability".into(),
                    interface: ci.name.clone(),
                    function: "".into(),
                    detail: format!("interface requires capability {cap}"),
                });
            }
        }
    }
    report
        .links
        .sort_by(|a, b| (&a.interface, &a.function).cmp(&(&b.interface, &b.function)));
    report.blockers.sort_by(|a, b| {
        (&a.category, &a.interface, &a.function, &a.detail).cmp(&(
            &b.category,
            &b.interface,
            &b.function,
            &b.detail,
        ))
    });
    report.adapters.sort();
    report.compatible = report.blockers.is_empty();
    report
}
fn resource_ownership_mismatch(a: &Type, b: &Type) -> bool {
    match (a, b) {
        (
            Type::Resource {
                name: x,
                ownership: xo,
            },
            Type::Resource {
                name: y,
                ownership: yo,
            },
        ) => x == y && xo != yo,
        (Type::List { element: x }, Type::List { element: y }) => resource_ownership_mismatch(x, y),
        (Type::Record { fields: x }, Type::Record { fields: y }) => x
            .iter()
            .any(|(n, t)| y.get(n).is_some_and(|u| resource_ownership_mismatch(t, u))),
        (Type::Variant { cases: x }, Type::Variant { cases: y }) => {
            x.iter().any(|(n, t)| match (t, y.get(n)) {
                (Some(t), Some(Some(u))) => resource_ownership_mismatch(t, u),
                _ => false,
            })
        }
        _ => false,
    }
}
fn read(path: &PathBuf) -> Result<Manifest, String> {
    let s = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let m: Manifest = serde_json::from_str(&s).map_err(|e| e.to_string())?;
    validate(&m)?;
    Ok(m)
}
fn main() -> ExitCode {
    let args = Args::parse();
    match read(&args.producer).and_then(|p| read(&args.consumer).map(|c| compare(&p, &c))) {
        Ok(r) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&r).expect("report serializes")
            );
            if r.compatible {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(3)
            }
        }
        Err(e) => {
            eprintln!("compatibility planning failed: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manifest(version: &str, export: Type, import: Type) -> (Manifest, Manifest) {
        let f = |name: &str, ty: Type| Function {
            name: "run".into(),
            params: vec![Parameter {
                name: name.into(),
                ty,
            }],
            results: vec![],
            capabilities: vec![],
        };
        let iface = |imports, exports| Interface {
            name: "api".into(),
            imports,
            exports,
            capabilities: vec![],
        };
        (
            Manifest {
                schema_version: 1,
                version: version.into(),
                interfaces: vec![iface(vec![], vec![f("x", export)])],
            },
            Manifest {
                schema_version: 1,
                version: "1".into(),
                interfaces: vec![iface(vec![f("x", import)], vec![])],
            },
        )
    }
    #[test]
    fn contravariant_record_growth_is_compatible_and_stable() {
        let producer_ty = Type::Record {
            fields: BTreeMap::from([("id".into(), Type::U32)]),
        };
        let consumer_ty = Type::Record {
            fields: BTreeMap::from([("id".into(), Type::U32), ("label".into(), Type::String)]),
        };
        let (p, c) = manifest("2", producer_ty, consumer_ty);
        let first = compare(&p, &c);
        assert!(first.compatible);
        assert_eq!(first, compare(&p, &c));
    }
    #[test]
    fn ownership_mismatch_blocks_link() {
        let ty = |ownership| Type::Resource {
            name: "file".into(),
            ownership,
        };
        let (p, c) = manifest("1", ty(Ownership::Owned), ty(Ownership::Borrowed));
        assert_eq!(compare(&p, &c).blockers[0].category, "ownership_mismatch");
    }
}
