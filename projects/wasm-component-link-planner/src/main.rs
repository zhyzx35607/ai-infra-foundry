use clap::Parser;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(about = "Plan offline links between bounded component interface manifests")]
struct Args {
    manifest: PathBuf,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    components: Vec<Component>,
}
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Component {
    name: String,
    imports: Vec<Import>,
    exports: Vec<Export>,
}
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Import {
    name: String,
    interface: String,
    ty: FunctionType,
}
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Export {
    name: String,
    interface: String,
    ty: FunctionType,
}
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct FunctionType {
    params: Vec<ValueType>,
    results: Vec<ValueType>,
}
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
enum ValueType {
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
}

#[derive(Debug, Serialize)]
struct Plan {
    schema_version: u32,
    bindings: Vec<Binding>,
    unresolved: Vec<Diagnostic>,
    dependency_order: Vec<String>,
}
#[derive(Debug, Serialize)]
struct Binding {
    consumer: String,
    import: String,
    provider: String,
    export: String,
}
#[derive(Debug, Serialize)]
struct Diagnostic {
    consumer: String,
    import: String,
    interface: String,
    reason: String,
    candidates: Vec<String>,
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:".contains(&b))
}
fn plan(m: Manifest) -> Result<Plan, String> {
    if m.schema_version != 1 {
        return Err("schema_version must be 1".into());
    }
    if m.components.is_empty() || m.components.len() > 256 {
        return Err("components must contain 1..=256 entries".into());
    }
    let mut components = BTreeMap::new();
    for c in m.components {
        if !valid_name(&c.name) || components.insert(c.name.clone(), c).is_some() {
            return Err("component names must be unique bounded identifiers".into());
        }
    }
    let mut bindings = Vec::new();
    let mut unresolved = Vec::new();
    let mut edges: BTreeMap<String, BTreeSet<String>> = components
        .keys()
        .map(|n| (n.clone(), BTreeSet::new()))
        .collect();
    let mut export_index: BTreeMap<(&str, &str), Vec<(&Component, &Export)>> = BTreeMap::new();
    for c in components.values() {
        if c.imports.len() > 1024 || c.exports.len() > 1024 {
            return Err(format!("component {} exceeds 1024 imports/exports", c.name));
        }
        let mut names = BTreeSet::new();
        for e in &c.exports {
            if !valid_name(&e.name)
                || !valid_name(&e.interface)
                || !names.insert((&e.interface, &e.name))
                || e.ty.params.len() > 64
                || e.ty.results.len() > 16
            {
                return Err(format!("invalid or duplicate export in {}", c.name));
            }
            export_index
                .entry((&e.interface, &e.name))
                .or_default()
                .push((c, e));
        }
        names.clear();
        for i in &c.imports {
            if !valid_name(&i.name)
                || !valid_name(&i.interface)
                || !names.insert((&i.interface, &i.name))
                || i.ty.params.len() > 64
                || i.ty.results.len() > 16
            {
                return Err(format!("invalid or duplicate import in {}", c.name));
            }
        }
    }
    for c in components.values() {
        for i in &c.imports {
            let matches = export_index
                .get(&(i.interface.as_str(), i.name.as_str()))
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|(provider, _)| provider.name != c.name)
                .collect::<Vec<_>>();
            let providers = matches
                .iter()
                .map(|(p, _)| p.name.clone())
                .collect::<BTreeSet<_>>();
            if providers.len() > 1 {
                unresolved.push(Diagnostic {
                    consumer: c.name.clone(),
                    import: i.name.clone(),
                    interface: i.interface.clone(),
                    reason: "ambiguous".into(),
                    candidates: providers.into_iter().collect(),
                });
            } else if let Some((p, e)) = matches.first() {
                if e.ty != i.ty {
                    unresolved.push(Diagnostic {
                        consumer: c.name.clone(),
                        import: i.name.clone(),
                        interface: i.interface.clone(),
                        reason: "incompatible_type".into(),
                        candidates: vec![p.name.clone()],
                    });
                } else {
                    bindings.push(Binding {
                        consumer: c.name.clone(),
                        import: i.name.clone(),
                        provider: p.name.clone(),
                        export: e.name.clone(),
                    });
                    edges.get_mut(&c.name).unwrap().insert(p.name.clone());
                }
            } else {
                unresolved.push(Diagnostic {
                    consumer: c.name.clone(),
                    import: i.name.clone(),
                    interface: i.interface.clone(),
                    reason: "missing".into(),
                    candidates: vec![],
                });
            }
        }
    }
    bindings.sort_by(|a, b| {
        (&a.consumer, &a.import, &a.provider).cmp(&(&b.consumer, &b.import, &b.provider))
    });
    unresolved.sort_by(|a, b| {
        (&a.consumer, &a.interface, &a.import).cmp(&(&b.consumer, &b.interface, &b.import))
    });
    // Dependencies precede consumers. Kahn's algorithm uses sorted ready nodes for stable output.
    let mut indegree: BTreeMap<String, usize> = components.keys().map(|n| (n.clone(), 0)).collect();
    for deps in edges.values() {
        for d in deps {
            *indegree.get_mut(d).unwrap() += 1;
        }
    }
    let mut ready = indegree
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(n, _)| n.clone())
        .collect::<BTreeSet<_>>();
    let mut order = Vec::new();
    while let Some(n) = ready.pop_first() {
        order.push(n.clone());
        for dep in &edges[&n] {
            let d = indegree.get_mut(dep).unwrap();
            *d -= 1;
            if *d == 0 {
                ready.insert(dep.clone());
            }
        }
    }
    if order.len() != components.len() {
        return Err("dependency cycle detected".into());
    }
    order.reverse();
    Ok(Plan {
        schema_version: 1,
        bindings,
        unresolved,
        dependency_order: order,
    })
}
fn main() -> ExitCode {
    let args = Args::parse();
    let result = fs::read_to_string(args.manifest)
        .map_err(|e| e.to_string())
        .and_then(|s| serde_json::from_str::<Manifest>(&s).map_err(|e| e.to_string()))
        .and_then(plan);
    match result {
        Ok(p) => {
            println!("{}", serde_json::to_string_pretty(&p).unwrap());
            if p.unresolved.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(3)
            }
        }
        Err(e) => {
            eprintln!("link planning failed: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn f(t: ValueType) -> FunctionType {
        FunctionType {
            params: vec![],
            results: vec![t],
        }
    }
    fn c(name: &str, imports: Vec<Import>, exports: Vec<Export>) -> Component {
        Component {
            name: name.into(),
            imports,
            exports,
        }
    }
    fn imp(n: &str) -> Import {
        Import {
            name: "run".into(),
            interface: n.into(),
            ty: f(ValueType::U32),
        }
    }
    fn exp(n: &str, t: ValueType) -> Export {
        Export {
            name: "run".into(),
            interface: n.into(),
            ty: f(t),
        }
    }
    #[test]
    fn resolves_orders_and_reports_missing_and_type_mismatch() {
        let p = plan(Manifest {
            schema_version: 1,
            components: vec![
                c("app", vec![imp("ok"), imp("bad"), imp("absent")], vec![]),
                c(
                    "lib",
                    vec![],
                    vec![exp("ok", ValueType::U32), exp("bad", ValueType::String)],
                ),
            ],
        })
        .unwrap();
        assert_eq!(p.bindings.len(), 1);
        assert_eq!(p.dependency_order, vec!["lib", "app"]);
        assert_eq!(
            p.unresolved
                .iter()
                .map(|d| d.reason.as_str())
                .collect::<Vec<_>>(),
            vec!["missing", "incompatible_type"]
        );
    }
    #[test]
    fn rejects_ambiguous_and_cycles() {
        let amb = plan(Manifest {
            schema_version: 1,
            components: vec![
                c("a", vec![imp("x")], vec![]),
                c("b", vec![], vec![exp("x", ValueType::U32)]),
                c("c", vec![], vec![exp("x", ValueType::U32)]),
            ],
        })
        .unwrap();
        assert_eq!(amb.unresolved[0].reason, "ambiguous");
        let cyc = plan(Manifest {
            schema_version: 1,
            components: vec![
                c(
                    "a",
                    vec![Import {
                        name: "x".into(),
                        interface: "i".into(),
                        ty: f(ValueType::U32),
                    }],
                    vec![Export {
                        name: "y".into(),
                        interface: "j".into(),
                        ty: f(ValueType::U32),
                    }],
                ),
                c(
                    "b",
                    vec![Import {
                        name: "y".into(),
                        interface: "j".into(),
                        ty: f(ValueType::U32),
                    }],
                    vec![Export {
                        name: "x".into(),
                        interface: "i".into(),
                        ty: f(ValueType::U32),
                    }],
                ),
            ],
        });
        assert!(cyc.unwrap_err().contains("cycle"));
    }
}
