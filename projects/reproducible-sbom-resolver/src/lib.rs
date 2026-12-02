use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub const API_VERSION: u32 = 1;
pub const MAX_INPUT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Component {
    pub name: String,
    pub version: String,
    pub purl: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub constraint: Option<String>,
    pub classification: String,
    pub provenance: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub provenance: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Graph {
    pub api_version: u32,
    pub components: Vec<Component>,
    pub edges: Vec<Edge>,
    pub cycles: Vec<Vec<String>>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub api_version: u32,
    pub manifest: Option<String>,
    pub lockfile: String,
    #[serde(default = "default_format")]
    pub format: String,
}
fn default_format() -> String {
    "graph".into()
}

#[derive(Debug, Clone)]
struct Dependency {
    name: String,
    constraint: Option<String>,
    source: String,
}

struct LockData {
    components: Vec<Component>,
    adjacency: BTreeMap<String, Vec<LockEdge>>,
    known: BTreeSet<String>,
}
#[derive(Debug, Clone)]
struct LockEdge {
    to: String,
    constraint: Option<String>,
    provenance: String,
}

fn read_bounded(path: &Path) -> Result<String, String> {
    let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if metadata.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "{} exceeds {MAX_INPUT_BYTES} byte limit",
            path.display()
        ));
    }
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}
fn package_id(name: &str, version: &str) -> String {
    format!("pkg:{}@{}", name, version)
}
fn component(name: &str, version: &str, ecosystem: &str) -> Component {
    Component {
        name: name.to_owned(),
        version: version.to_owned(),
        purl: format!("pkg:{ecosystem}/{name}@{version}"),
    }
}
fn manifest_dependencies(path: &str, text: &str) -> Result<Vec<Dependency>, String> {
    let value: toml::Value =
        toml::from_str(text).map_err(|e| format!("invalid Cargo manifest: {e}"))?;
    let mut deps = Vec::new();
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(table) = value.get(section).and_then(toml::Value::as_table) {
            for (name, spec) in table {
                let constraint = spec
                    .as_str()
                    .or_else(|| spec.get("version").and_then(toml::Value::as_str))
                    .map(str::to_owned);
                deps.push(Dependency {
                    name: name.clone(),
                    constraint,
                    source: format!("{path}:{section}.{name}"),
                });
            }
        }
    }
    if let Some(targets) = value.get("target").and_then(toml::Value::as_table) {
        for (target, config) in targets {
            for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(table) = config.get(section).and_then(toml::Value::as_table) {
                    for (name, spec) in table {
                        let constraint = spec
                            .as_str()
                            .or_else(|| spec.get("version").and_then(toml::Value::as_str))
                            .map(str::to_owned);
                        deps.push(Dependency {
                            name: name.clone(),
                            constraint,
                            source: format!("{path}:target.{target}.{section}.{name}"),
                        });
                    }
                }
            }
        }
    }
    deps.sort_by(|a, b| a.name.cmp(&b.name).then(a.source.cmp(&b.source)));
    Ok(deps)
}
fn lock_cargo(text: &str) -> Result<LockData, String> {
    let value: toml::Value =
        toml::from_str(text).map_err(|e| format!("invalid Cargo.lock: {e}"))?;
    let mut components = Vec::new();
    let mut deps = BTreeMap::new();
    let mut known = BTreeSet::new();
    let packages = value
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or("Cargo.lock has no package array")?;
    for p in packages {
        let name = p
            .get("name")
            .and_then(toml::Value::as_str)
            .ok_or("Cargo.lock package missing name")?;
        let version = p
            .get("version")
            .and_then(toml::Value::as_str)
            .ok_or("Cargo.lock package missing version")?;
        let id = package_id(name, version);
        known.insert(id.clone());
        components.push(component(name, version, "cargo"));
        let list = p
            .get("dependencies")
            .and_then(toml::Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut targets = Vec::new();
        for item in list {
            if let Some(raw) = item.as_str() {
                let fields: Vec<&str> = raw.split_whitespace().collect();
                if fields.len() >= 2 {
                    targets.push(LockEdge {
                        to: package_id(fields[0], fields[1]),
                        constraint: None,
                        provenance: format!(
                            "Cargo.lock:package.{name}@{version}.dependencies:{raw}"
                        ),
                    });
                }
            }
        }
        targets.sort_by(|a, b| a.to.cmp(&b.to).then(a.provenance.cmp(&b.provenance)));
        targets.dedup_by(|a, b| a.to == b.to && a.provenance == b.provenance);
        deps.insert(id, targets);
    }
    Ok(LockData {
        components,
        adjacency: deps,
        known,
    })
}
fn lock_npm(text: &str) -> Result<LockData, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("invalid package-lock.json: {e}"))?;
    let packages = value
        .get("packages")
        .and_then(Value::as_object)
        .ok_or("package-lock.json must contain packages map (lockfileVersion 2 or 3)")?;
    let mut components = Vec::new();
    let mut deps = BTreeMap::new();
    let mut known = BTreeSet::new();
    for (location, package) in packages {
        if location.is_empty() {
            continue;
        }
        let Some(name) = package
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| location.rsplit("node_modules/").next())
        else {
            continue;
        };
        let Some(version) = package.get("version").and_then(Value::as_str) else {
            continue;
        };
        let id = package_id(name, version);
        known.insert(id.clone());
        components.push(component(name, version, "npm"));
        let mut targets = Vec::new();
        if let Some(dependencies) = package.get("dependencies").and_then(Value::as_object) {
            for (dep_name, spec) in dependencies {
                let constraint = spec.get("version").and_then(Value::as_str).unwrap_or("");
                let resolved = packages
                    .iter()
                    .find(|(loc, p)| {
                        loc.ends_with(&format!("node_modules/{dep_name}"))
                            && p.get("version").and_then(Value::as_str) == Some(constraint)
                    })
                    .and_then(|(loc, p)| {
                        p.get("name")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or_else(|| loc.rsplit("node_modules/").next().map(str::to_owned))
                    })
                    .unwrap_or_else(|| dep_name.clone());
                targets.push(LockEdge {
                    to: package_id(&resolved, constraint),
                    constraint: Some(constraint.to_owned()),
                    provenance: format!("packages.{location}.dependencies.{dep_name}"),
                });
            }
        }
        targets.sort_by(|a, b| a.to.cmp(&b.to).then(a.provenance.cmp(&b.provenance)));
        targets.dedup_by(|a, b| a.to == b.to && a.provenance == b.provenance);
        deps.insert(id, targets);
    }
    Ok(LockData {
        components,
        adjacency: deps,
        known,
    })
}

pub fn resolve(lockfile: &Path, manifest: Option<&Path>) -> Result<Graph, String> {
    let lock_text = read_bounded(lockfile)?;
    let lock_path = lockfile.display().to_string();
    let (mut lock_data, ecosystem) =
        if lockfile.file_name().and_then(|n| n.to_str()) == Some("Cargo.lock") {
            (lock_cargo(&lock_text)?, "cargo")
        } else if lockfile
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "package-lock.json")
        {
            (lock_npm(&lock_text)?, "npm")
        } else {
            return Err("unsupported lockfile, expected Cargo.lock or package-lock.json".into());
        };
    lock_data.components.sort();
    lock_data.components.dedup();
    let mut diagnostics = Vec::new();
    let mut edges = Vec::new();
    let mut root_declarations: Vec<(String, Option<String>, String, String)> = Vec::new();
    let mut manifest_root_id = None;
    let roots: Vec<(String, Option<String>, String)> = if let Some(path) = manifest {
        let p = path.display().to_string();
        let text = read_bounded(path)?;
        if ecosystem == "cargo" {
            let deps = manifest_dependencies(&p, &text)?;
            root_declarations.extend(deps.iter().map(|d| {
                (
                    d.name.clone(),
                    d.constraint.clone(),
                    d.source.clone(),
                    String::new(),
                )
            }));
            let package_name = toml::from_str::<toml::Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("package")
                        .and_then(|x| x.get("name"))
                        .and_then(toml::Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "root".into());
            let package_version = toml::from_str::<toml::Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("package")
                        .and_then(|x| x.get("version"))
                        .and_then(toml::Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "0.0.0".into());
            manifest_root_id = Some(package_id(&package_name, &package_version));
            lock_data
                .components
                .push(component(&package_name, &package_version, "cargo"));
            deps.into_iter()
                .map(|d| {
                    (
                        package_id(&package_name, &package_version),
                        Some(d.name),
                        format!(
                            "{} constraint {}",
                            d.source,
                            d.constraint.unwrap_or_default()
                        ),
                    )
                })
                .collect()
        } else {
            let value: Value =
                serde_json::from_str(&text).map_err(|e| format!("invalid package.json: {e}"))?;
            let name = value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("root")
                .to_owned();
            let version = value
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("0.0.0")
                .to_owned();
            manifest_root_id = Some(package_id(&name, &version));
            lock_data.components.push(component(&name, &version, "npm"));
            let mut out = Vec::new();
            for section in ["dependencies", "devDependencies", "optionalDependencies"] {
                if let Some(map) = value.get(section).and_then(Value::as_object) {
                    for (dep, spec) in map {
                        root_declarations.push((
                            dep.clone(),
                            spec.as_str().map(str::to_owned),
                            format!("{p}:{section}.{dep}"),
                            String::new(),
                        ));
                        out.push((
                            package_id(&name, &version),
                            Some(dep.clone()),
                            format!(
                                "{p}:{section}.{dep} constraint {}",
                                spec.as_str().unwrap_or("")
                            ),
                        ));
                    }
                }
            }
            out
        }
    } else {
        Vec::new()
    };
    let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in &lock_data.components {
        by_name
            .entry(c.name.clone())
            .or_default()
            .push(package_id(&c.name, &c.version));
    }
    for (from, name, source) in roots {
        if let Some(name) = name {
            let matches = by_name.get(&name).cloned().unwrap_or_default();
            let constraint = source
                .rsplit_once(" constraint ")
                .map(|(_, value)| value.to_owned());
            if matches.len() == 1 {
                edges.push(Edge {
                    from,
                    to: matches[0].clone(),
                    constraint,
                    classification: "direct".into(),
                    provenance: source,
                });
            } else {
                diagnostics.push(Diagnostic {
                    code: if matches.is_empty() {
                        "unresolved_dependency"
                    } else {
                        "ambiguous_dependency"
                    }
                    .into(),
                    message: format!(
                        "direct dependency {name} resolves to {} locked packages",
                        matches.len()
                    ),
                    provenance: source,
                });
            }
        }
    }
    for (from, targets) in &lock_data.adjacency {
        for edge in targets {
            if lock_data.known.contains(&edge.to) {
                edges.push(Edge {
                    from: from.clone(),
                    to: edge.to.clone(),
                    constraint: edge.constraint.clone(),
                    classification: "transitive".into(),
                    provenance: if ecosystem == "cargo" {
                        edge.provenance.clone()
                    } else {
                        format!("{lock_path}:{}", edge.provenance)
                    },
                });
            } else {
                diagnostics.push(Diagnostic {
                    code: "unresolved_lock_edge".into(),
                    message: format!("locked dependency reference {} is absent", edge.to),
                    provenance: if ecosystem == "cargo" {
                        edge.provenance.clone()
                    } else {
                        format!("{lock_path}:{}", edge.provenance)
                    },
                });
            }
        }
    }
    edges.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then(a.to.cmp(&b.to))
            .then(a.provenance.cmp(&b.provenance))
    });
    diagnostics.sort_by(|a, b| a.provenance.cmp(&b.provenance).then(a.code.cmp(&b.code)));
    let cycles = find_cycles(&lock_data.adjacency);
    for cycle in &cycles {
        diagnostics.push(Diagnostic {
            code: "dependency_cycle".into(),
            message: format!("dependency cycle: {}", cycle.join(" -> ")),
            provenance: lock_path.clone(),
        });
    }
    // A direct dependency with multiple locked candidates is a version conflict, even
    // though each candidate may satisfy a distinct manifest declaration.
    let mut direct_by_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (root, targets) in &lock_data.adjacency {
        if manifest_root_id.as_deref() != Some(root.as_str()) {
            continue;
        }
        for target in targets {
            if let Some(component) = lock_data
                .components
                .iter()
                .find(|component| package_id(&component.name, &component.version) == target.to)
            {
                direct_by_name
                    .entry(component.name.clone())
                    .or_default()
                    .insert(target.to.clone());
            }
        }
    }
    for (name, versions) in direct_by_name {
        diagnostics.push(Diagnostic {
            code: "conflicting_dependency_versions".into(),
            message: format!(
                "direct dependency {name} resolves to conflicting locked versions: {}",
                versions.into_iter().collect::<Vec<_>>().join(", ")
            ),
            provenance: root_declarations
                .iter()
                .filter(|d| d.0 == name)
                .map(|d| d.2.clone())
                .collect::<Vec<_>>()
                .join(", "),
        });
    }
    diagnostics.sort_by(|a, b| a.provenance.cmp(&b.provenance).then(a.code.cmp(&b.code)));
    Ok(Graph {
        api_version: API_VERSION,
        components: lock_data.components,
        edges,
        cycles,
        diagnostics,
    })
}
fn find_cycles(adjacency: &BTreeMap<String, Vec<LockEdge>>) -> Vec<Vec<String>> {
    fn visit(
        node: &str,
        adj: &BTreeMap<String, Vec<LockEdge>>,
        stack: &mut Vec<String>,
        active: &mut BTreeSet<String>,
        done: &mut BTreeSet<String>,
        cycles: &mut BTreeSet<Vec<String>>,
    ) {
        if active.contains(node) {
            if let Some(i) = stack.iter().position(|x| x == node) {
                let mut c = stack[i..].to_vec();
                c.sort();
                cycles.insert(c);
            }
            return;
        }
        if done.contains(node) {
            return;
        }
        active.insert(node.to_string());
        stack.push(node.to_string());
        if let Some(children) = adj.get(node) {
            for child in children {
                visit(&child.to, adj, stack, active, done, cycles);
            }
        }
        stack.pop();
        active.remove(node);
        done.insert(node.to_string());
    }
    let mut cycles = BTreeSet::new();
    let mut done = BTreeSet::new();
    for node in adjacency.keys() {
        visit(
            node,
            adjacency,
            &mut Vec::new(),
            &mut BTreeSet::new(),
            &mut done,
            &mut cycles,
        );
    }
    cycles.into_iter().collect()
}
pub fn serialize(graph: &Graph, format: &str) -> Result<String, String> {
    let value=match format {
        "graph" => serde_json::to_value(graph),
        "cyclonedx" => Ok(json!({"bomFormat":"CycloneDX","specVersion":"1.5","version":1,"metadata":{"tools":{"components":[{"type":"application","name":"reproducible-sbom-resolver","version":env!("CARGO_PKG_VERSION")}] }},"components":graph.components.iter().map(|c|json!({"type":"library","name":c.name,"version":c.version,"purl":c.purl,"bom-ref":c.purl})).collect::<Vec<_>>(),"dependencies":graph.edges.iter().map(|e|json!({"ref":e.from,"dependsOn":[e.to],"properties":[{"name":"classification","value":e.classification},{"name":"provenance","value":e.provenance},{"name":"constraint","value":e.constraint}]})).collect::<Vec<_>>(),"properties":[{"name":"resolver:apiVersion","value":graph.api_version.to_string()}],"diagnostics":graph.diagnostics})),
        "spdx" => Ok(json!({"spdxVersion":"SPDX-2.3","dataLicense":"CC0-1.0","SPDXID":"SPDXRef-DOCUMENT","name":"resolved-dependencies","documentNamespace":format!("https://example.invalid/spdx/{}",stable_digest(&serde_json::to_string(graph).unwrap_or_default())),"packages":graph.components.iter().enumerate().map(|(i,c)|json!({"name":c.name,"versionInfo":c.version,"SPDXID":format!("SPDXRef-Package-{i}"),"externalRefs":[{"referenceCategory":"PACKAGE-MANAGER","referenceType":"purl","referenceLocator":c.purl}],"licenseConcluded":"NOASSERTION","downloadLocation":"NOASSERTION"})).collect::<Vec<_>>(),"relationships":graph.edges.iter().map(|e|json!({"spdxElementId":e.from,"relationshipType":"DEPENDS_ON","relatedSpdxElement":e.to,"comment":format!("{}; constraint={}; {}",e.classification,e.constraint.as_deref().unwrap_or(""),e.provenance)})).collect::<Vec<_>>(),"annotations":graph.diagnostics})),
        _=>return Err(format!("unknown output format {format:?}")),
    }.map_err(|e|e.to_string())?;
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}
fn stable_digest(input: &str) -> String {
    let mut h = 0xcbf29ce484222325u64;
    for b in input.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}
pub fn run_request(request: Request, base: &Path) -> Result<String, String> {
    if request.api_version != API_VERSION {
        return Err(format!("unsupported API version {}", request.api_version));
    }
    let lock = base.join(request.lockfile);
    let manifest = request.manifest.map(|p| base.join(p));
    let graph = resolve(&lock, manifest.as_deref())?;
    serialize(&graph, &request.format)
}
pub fn resolve_path(path: &Path, manifest: Option<&Path>) -> Result<Graph, String> {
    resolve(path, manifest)
}
