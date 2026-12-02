use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
};

const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 512;

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub manifest: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Activation {
    pub package: String,
    pub target: String,
    pub features: Vec<String>,
    pub path: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Contributor {
    pub package: String,
    pub feature: String,
    pub paths: Vec<Vec<String>>,
}
#[derive(Clone, Debug, Serialize)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub root: String,
    pub target: String,
    pub activations: Vec<Activation>,
    pub contributors: Vec<Contributor>,
    pub locked_packages: Vec<LockedPackage>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone)]
struct Dependency {
    alias: String,
    package: String,
    path: Option<PathBuf>,
    features: Vec<String>,
    optional: bool,
    default_features: bool,
    kind: String,
    target: Option<String>,
}
#[derive(Clone)]
struct Package {
    name: String,
    manifest: PathBuf,
    features: BTreeMap<String, Vec<String>>,
    dependencies: Vec<Dependency>,
}

fn parse_dep(
    alias: &str,
    v: &toml::Value,
    kind: &str,
    target: Option<String>,
    base: &Path,
) -> Option<Dependency> {
    let mut d = Dependency {
        alias: alias.to_owned(),
        package: alias.to_owned(),
        path: None,
        features: vec![],
        optional: false,
        default_features: true,
        kind: kind.to_owned(),
        target,
    };
    if let Some(version) = v.as_str() {
        let _ = version;
        return Some(d);
    }
    let t = v.as_table()?;
    if let Some(p) = t.get("package").and_then(toml::Value::as_str) {
        d.package = p.to_owned();
    }
    if let Some(p) = t.get("path").and_then(toml::Value::as_str) {
        d.path = Some(base.join(p).join("Cargo.toml"));
    }
    d.features = t
        .get("features")
        .and_then(toml::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(toml::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    d.optional = t
        .get("optional")
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    d.default_features = t
        .get("default-features")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    Some(d)
}
fn dep_table(
    v: Option<&toml::Value>,
    kind: &str,
    target: Option<String>,
    base: &Path,
    out: &mut Vec<Dependency>,
) {
    if let Some(t) = v.and_then(toml::Value::as_table) {
        for (a, value) in t {
            if let Some(d) = parse_dep(a, value, kind, target.clone(), base) {
                out.push(d);
            }
        }
    }
}
fn load_package(path: &Path) -> Result<Package, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err("manifest exceeds 2 MiB limit".into());
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let doc: toml::Value = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let p = doc
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or("missing [package]")?;
    let name = p
        .get("name")
        .and_then(toml::Value::as_str)
        .ok_or("missing package.name")?
        .to_owned();
    let features = doc
        .get("features")
        .and_then(toml::Value::as_table)
        .map(|t| {
            t.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(toml::Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let mut dependencies = vec![];
    let base = path.parent().unwrap_or(Path::new("."));
    dep_table(
        doc.get("dependencies"),
        "normal",
        None,
        base,
        &mut dependencies,
    );
    dep_table(
        doc.get("dev-dependencies"),
        "dev",
        None,
        base,
        &mut dependencies,
    );
    dep_table(
        doc.get("build-dependencies"),
        "build",
        None,
        base,
        &mut dependencies,
    );
    if let Some(targets) = doc.get("target").and_then(toml::Value::as_table) {
        for (target, table) in targets {
            dep_table(
                table.get("dependencies"),
                "normal",
                Some(target.clone()),
                base,
                &mut dependencies,
            );
            dep_table(
                table.get("dev-dependencies"),
                "dev",
                Some(target.clone()),
                base,
                &mut dependencies,
            );
            dep_table(
                table.get("build-dependencies"),
                "build",
                Some(target.clone()),
                base,
                &mut dependencies,
            );
        }
    }
    Ok(Package {
        name,
        manifest: path.to_path_buf(),
        features,
        dependencies,
    })
}

pub fn analyze(manifest: &Path, target: &str, requested: &[String]) -> Result<Report, String> {
    let root = load_package(manifest)?;
    let mut packages = BTreeMap::<String, Package>::new();
    let mut diagnostics = vec![];
    let lock_path = manifest
        .parent()
        .unwrap_or(Path::new("."))
        .join("Cargo.lock");
    let mut locked_packages = Vec::new();
    if lock_path.exists() {
        let metadata = fs::metadata(&lock_path).map_err(|e| e.to_string())?;
        if metadata.len() > MAX_MANIFEST_BYTES {
            diagnostics.push(Diagnostic {
                manifest: lock_path.display().to_string(),
                message: "lockfile exceeds 2 MiB limit".into(),
            });
        } else {
            let lock_text = fs::read_to_string(&lock_path).map_err(|e| e.to_string())?;
            match lock_text.parse::<toml::Value>() {
                Ok(lock) => {
                    if let Some(records) = lock.get("package").and_then(toml::Value::as_array) {
                        for record in records {
                            if let (Some(name), Some(version)) = (
                                record.get("name").and_then(toml::Value::as_str),
                                record.get("version").and_then(toml::Value::as_str),
                            ) {
                                locked_packages.push(LockedPackage {
                                    name: name.to_owned(),
                                    version: version.to_owned(),
                                });
                            }
                        }
                    }
                }
                Err(error) => diagnostics.push(Diagnostic {
                    manifest: lock_path.display().to_string(),
                    message: format!("invalid lockfile TOML: {error}"),
                }),
            }
        }
    }
    let mut queue = VecDeque::from([root.clone()]);
    let mut seen_paths = BTreeSet::new();
    while let Some(pkg) = queue.pop_front() {
        if packages.contains_key(&pkg.name) {
            continue;
        }
        if packages.len() >= MAX_FILES {
            return Err("workspace traversal exceeds 512 manifests".into());
        }
        seen_paths.insert(pkg.manifest.clone());
        for d in &pkg.dependencies {
            if d.path.is_none() {
                diagnostics.push(Diagnostic { manifest: pkg.manifest.display().to_string(), message: format!("{} dependency {} is registry or unresolved and cannot be traversed offline", d.kind, d.alias) });
            }
            if let Some(path) = &d.path {
                match load_package(path) {
                    Ok(child) => queue.push_back(child),
                    Err(e) => diagnostics.push(Diagnostic {
                        manifest: path.display().to_string(),
                        message: format!("{} dependency {}: {e}", d.kind, d.alias),
                    }),
                }
            }
        }
        packages.insert(pkg.name.clone(), pkg);
    }
    let mut enabled = BTreeMap::<String, BTreeSet<String>>::new();
    let mut paths = BTreeMap::<(String, String), Vec<String>>::new();
    let mut work = VecDeque::<(String, String, Vec<String>)>::new();
    work.push_back((
        root.name.clone(),
        "default".to_owned(),
        vec![root.name.clone()],
    ));
    for f in requested {
        work.push_back((root.name.clone(), f.clone(), vec![root.name.clone()]));
    }
    let mut active_edges = BTreeSet::<(String, String)>::new();
    while let Some((name, feature, path)) = work.pop_front() {
        if !enabled
            .entry(name.clone())
            .or_default()
            .insert(feature.clone())
        {
            continue;
        }
        paths.insert((name.clone(), feature.clone()), path.clone());
        let Some(pkg) = packages.get(&name) else {
            continue;
        };
        for dependency in pkg.dependencies.iter().filter(|d| {
            !d.optional
                && d.target
                    .as_deref()
                    .is_none_or(|condition| target_matches(condition, target))
        }) {
            active_edges.insert((name.clone(), dependency.alias.clone()));
        }
        if feature == "default" || pkg.features.contains_key(&feature) {
            if let Some(items) = pkg.features.get(&feature) {
                for item in items {
                    if let Some(depfeat) = item.strip_prefix("dep:") {
                        active_edges.insert((name.clone(), depfeat.to_owned()));
                    } else if let Some((dep, feat)) = item.split_once('/') {
                        let dep = dep.trim_end_matches('?');
                        let child = dependency_package(pkg, dep);
                        let mut child_path = path.clone();
                        child_path.push(child.clone());
                        work.push_back((child, feat.to_owned(), child_path));
                    } else {
                        work.push_back((name.clone(), item.clone(), path.clone()));
                    }
                }
            }
        } else if pkg
            .dependencies
            .iter()
            .any(|d| d.alias == feature && d.optional)
        {
            active_edges.insert((name.clone(), feature.clone()));
        }
        let edges: Vec<_> = pkg
            .dependencies
            .iter()
            .filter(|d| {
                d.alias == feature
                    && d.optional
                    && d.target
                        .as_deref()
                        .is_none_or(|condition| target_matches(condition, target))
            })
            .cloned()
            .collect();
        for d in edges {
            activate_dependency(&mut work, &mut active_edges, &name, &d, &path, &packages);
        }
    }
    // Propagate dependency activation to a fixed point, including requested features/defaults.
    loop {
        let before = enabled
            .iter()
            .map(|(n, s)| (n.clone(), s.len()))
            .collect::<BTreeMap<_, _>>();
        let edge_list: Vec<_> = active_edges.iter().cloned().collect();
        for (parent, alias) in edge_list {
            if let Some(pkg) = packages.get(&parent) {
                if let Some(d) = pkg.dependencies.iter().find(|d| d.alias == alias) {
                    if d.target
                        .as_deref()
                        .is_some_and(|condition| !target_matches(condition, target))
                    {
                        continue;
                    }
                    let child = dependency_package(pkg, &d.alias);
                    if d.default_features {
                        work.push_back((
                            child.clone(),
                            "default".into(),
                            vec![parent.clone(), child.clone()],
                        ));
                    }
                    for f in &d.features {
                        work.push_back((
                            child.clone(),
                            f.clone(),
                            vec![parent.clone(), child.clone()],
                        ));
                    }
                }
            }
        }
        while let Some((n, f, p)) = work.pop_front() {
            if enabled.entry(n.clone()).or_default().insert(f.clone()) {
                paths.insert((n.clone(), f.clone()), p.clone());
                if let Some(pkg) = packages.get(&n) {
                    if let Some(items) = pkg.features.get(&f) {
                        for item in items {
                            if let Some(dep) = item.strip_prefix("dep:") {
                                active_edges.insert((n.clone(), dep.to_owned()));
                            } else if let Some((dep, feat)) = item.split_once('/') {
                                let dep = dep.trim_end_matches('?');
                                let child = dependency_package(pkg, dep);
                                if pkg.dependencies.iter().any(|d| d.alias == dep) {
                                    active_edges.insert((n.clone(), dep.to_owned()));
                                }
                                let mut child_path = p.clone();
                                child_path.push(child.clone());
                                work.push_back((child, feat.to_owned(), child_path));
                            } else {
                                work.push_back((n.clone(), item.clone(), p.clone()));
                            }
                        }
                    }
                }
            }
        }
        let after = enabled
            .iter()
            .map(|(n, s)| (n.clone(), s.len()))
            .collect::<BTreeMap<_, _>>();
        if before == after {
            break;
        }
    }
    let mut activations = vec![];
    for (name, feats) in &enabled {
        let mut targets = BTreeSet::new();
        targets.insert(target.to_owned());
        let path = feats
            .iter()
            .filter_map(|f| paths.get(&(name.clone(), f.clone())))
            .min_by_key(|p| p.len())
            .cloned()
            .unwrap_or_else(|| vec![name.clone()]);
        for t in targets {
            activations.push(Activation {
                package: name.clone(),
                target: t,
                features: feats.iter().cloned().collect(),
                path: path.clone(),
            });
        }
    }
    activations.sort_by(|a, b| a.package.cmp(&b.package));
    let mut contributors = vec![];
    for a in &activations {
        for f in &a.features {
            let pp = packages.get(&a.package).and_then(|p| p.features.get(f));
            if pp.is_some() {
                contributors.push(Contributor {
                    package: a.package.clone(),
                    feature: f.clone(),
                    paths: vec![paths
                        .get(&(a.package.clone(), f.clone()))
                        .cloned()
                        .unwrap_or_else(|| vec![a.package.clone()])],
                });
            }
        }
    }
    contributors.sort_by(|a, b| {
        b.paths
            .len()
            .cmp(&a.paths.len())
            .then(a.package.cmp(&b.package))
            .then(a.feature.cmp(&b.feature))
    });
    let _ = seen_paths;
    Ok(Report {
        root: root.name,
        target: target.to_owned(),
        activations,
        contributors,
        locked_packages,
        diagnostics,
    })
}
fn dependency_package(pkg: &Package, alias: &str) -> String {
    pkg.dependencies
        .iter()
        .find(|d| d.alias == alias)
        .map(|d| d.package.clone())
        .unwrap_or_else(|| alias.to_owned())
}
fn activate_dependency(
    _work: &mut VecDeque<(String, String, Vec<String>)>,
    edges: &mut BTreeSet<(String, String)>,
    parent: &str,
    d: &Dependency,
    _path: &[String],
    _packages: &BTreeMap<String, Package>,
) {
    edges.insert((parent.to_owned(), d.alias.clone()));
}

pub fn compare(before: &Report, after: &Report) -> BTreeMap<String, Vec<String>> {
    let a: BTreeMap<_, _> = before
        .activations
        .iter()
        .map(|x| {
            (
                x.package.clone(),
                x.features.iter().cloned().collect::<BTreeSet<_>>(),
            )
        })
        .collect();
    let b: BTreeMap<_, _> = after
        .activations
        .iter()
        .map(|x| {
            (
                x.package.clone(),
                x.features.iter().cloned().collect::<BTreeSet<_>>(),
            )
        })
        .collect();
    let mut changes = BTreeMap::new();
    for (p, fs) in &b {
        let old = a.get(p);
        let added = fs
            .iter()
            .filter(|f| !old.is_some_and(|o| o.contains(*f)))
            .cloned()
            .collect::<Vec<_>>();
        if !added.is_empty() {
            changes.insert(p.clone(), added);
        }
    }
    changes
}

pub fn workspace_manifest(path: &Path, member: Option<&str>) -> Result<PathBuf, String> {
    let doc: toml::Value = fs::read_to_string(path)
        .map_err(|e| e.to_string())?
        .parse()
        .map_err(|e: toml::de::Error| e.to_string())?;
    let members = doc
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .ok_or("workspace members missing")?;
    let parent = path.parent().unwrap_or(Path::new("."));
    if let Some(member) = member {
        let candidate = parent.join(member).join("Cargo.toml");
        if members.iter().any(|m| m.as_str() == Some(member)) && candidate.exists() {
            return Ok(candidate);
        }
        return Err(format!("workspace member {member:?} not found"));
    }
    for m in members {
        if let Some(s) = m.as_str() {
            let candidate = parent.join(s).join("Cargo.toml");
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }
    Err("no workspace member manifest found".into())
}

fn target_matches(condition: &str, target: &str) -> bool {
    if condition == target {
        return true;
    }
    let Some(inner) = condition
        .strip_prefix("cfg(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    cfg_expr(inner, target)
}

fn cfg_expr(expr: &str, target: &str) -> bool {
    let expr = expr.trim();
    for (op, negate) in [("all", true), ("any", false)] {
        if let Some(body) = expr
            .strip_prefix(op)
            .and_then(|s| s.trim_start().strip_prefix('('))
            .and_then(|s| s.strip_suffix(')'))
        {
            let parts = split_cfg_args(body);
            return if negate {
                parts.iter().all(|p| cfg_expr(p, target))
            } else {
                parts.iter().any(|p| cfg_expr(p, target))
            };
        }
    }
    if let Some(body) = expr.strip_prefix("not(").and_then(|s| s.strip_suffix(')')) {
        return !cfg_expr(body, target);
    }
    let parts = target.split('-').collect::<Vec<_>>();
    let (arch, vendor, os, env) = if parts.len() >= 4 {
        (parts[0], parts[1], parts[2], parts[3..].join("-"))
    } else if parts.len() == 3 {
        (parts[0], parts[1], parts[2], String::new())
    } else {
        (target, "", "", String::new())
    };
    match expr {
        "unix" => matches!(
            os,
            "linux"
                | "android"
                | "darwin"
                | "freebsd"
                | "openbsd"
                | "netbsd"
                | "dragonfly"
                | "solaris"
                | "illumos"
        ),
        "windows" => os == "windows",
        _ => expr.split_once('=').is_some_and(|(key, value)| {
            let value = value.trim().trim_matches('"');
            match key.trim() {
                "target_arch" => arch == value,
                "target_vendor" => vendor == value,
                "target_os" => os == value,
                "target_env" => env == value,
                "target_family" => {
                    (value == "unix"
                        && (os == "linux"
                            || os == "android"
                            || os == "darwin"
                            || os.ends_with("bsd")))
                        || (value == "windows" && os == "windows")
                }
                _ => false,
            }
        }),
    }
}

fn split_cfg_args(body: &str) -> Vec<&str> {
    let (mut args, mut start, mut depth, mut quoted, mut escaped) =
        (Vec::new(), 0, 0, false, false);
    for (i, ch) in body.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
        } else {
            match ch {
                '"' => quoted = true,
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    args.push(body[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
    }
    if start < body.len() {
        args.push(body[start..].trim());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_forwarded_features_include_shortest_dependency_paths() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/Cargo.toml");
        let report = analyze(&manifest, "x86_64-unknown-linux-gnu", &["app".into()]).unwrap();
        let engine = report
            .activations
            .iter()
            .find(|a| a.package == "engine")
            .unwrap();
        assert!(engine.features.contains(&"simd".to_owned()));
        assert!(engine.features.contains(&"fast".to_owned()));
        assert_eq!(engine.path, vec!["auditor-app", "engine"]);
        let codec = report
            .activations
            .iter()
            .find(|a| a.package == "codec")
            .unwrap();
        assert!(codec.features.contains(&"serde".to_owned()));
        assert!(codec.features.contains(&"alloc".to_owned()));
        assert_eq!(codec.path, vec!["auditor-app", "codec"]);
    }

    #[test]
    fn selects_requested_workspace_member_and_matches_cfg_dependencies() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/workspace");
        let manifest = base.join("Cargo.toml");
        let chosen = workspace_manifest(&manifest, Some("second")).unwrap();
        assert!(chosen.ends_with("second/Cargo.toml"));
        assert!(workspace_manifest(&manifest, Some("missing")).is_err());
        let report = analyze(&chosen, "x86_64-unknown-linux-gnu", &[]).unwrap();
        assert!(report.activations.iter().any(|a| a.package == "linux-only"));
        assert!(!report
            .activations
            .iter()
            .any(|a| a.package == "windows-only"));
        assert!(target_matches(
            "cfg(all(target_arch = \"x86_64\", unix))",
            "x86_64-unknown-linux-gnu"
        ));
        assert!(!target_matches(
            "cfg(any(target_os = \"windows\", target_arch = \"aarch64\"))",
            "x86_64-unknown-linux-gnu"
        ));
    }
}
