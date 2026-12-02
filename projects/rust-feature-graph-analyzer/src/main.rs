use serde::Serialize;
use std::{collections::{BTreeMap, BTreeSet, VecDeque}, env, fs, path::{Path, PathBuf}, process};

const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_MEMBERS: usize = 512;
const MAX_FEATURES: usize = 4096;

#[derive(Clone, Serialize)]
struct Diagnostic { manifest: String, line: usize, message: String }
#[derive(Clone, Serialize)]
struct Edge { from: String, to: String, dependency: String, optional: bool, manifest: String, line: usize }
#[derive(Clone, Serialize)]
struct Activation { crate_name: String, feature: String, via: String }
#[derive(Serialize)]
struct Report { version: u32, roots: Vec<String>, crates: Vec<String>, edges: Vec<Edge>, activated: Vec<Activation>, cycles: Vec<Vec<String>>, unreachable: Vec<String>, optional_hotspots: Vec<String>, diagnostics: Vec<Diagnostic> }
#[derive(Clone)]
struct Dep { alias: String, package: String, path: PathBuf, optional: bool, features: Vec<String>, line: usize }
struct Crate { name: String, manifest: String, features: BTreeMap<String, Vec<String>>, deps: Vec<Dep> }

fn line_of(text: &str, key: &str) -> usize {
    text.lines().position(|line| line.trim_start().starts_with(key)).map_or(1, |i| i + 1)
}
fn diagnostic(out: &mut Vec<Diagnostic>, path: &str, line: usize, message: impl Into<String>) {
    out.push(Diagnostic { manifest: path.into(), line, message: message.into() });
}
fn parse_crate(manifest: &Path, diagnostics: &mut Vec<Diagnostic>) -> Option<Crate> {
    let display = manifest.to_string_lossy().replace('\\', "/");
    let meta = fs::metadata(manifest).ok()?;
    if meta.len() > MAX_MANIFEST { diagnostic(diagnostics, &display, 1, "manifest exceeds 1 MiB limit"); return None; }
    let text = fs::read_to_string(manifest).ok()?;
    let doc: toml::Value = match text.parse() { Ok(v) => v, Err(e) => { diagnostic(diagnostics, &display, e.span().map_or(1, |s| text[..s.start].bytes().filter(|b| *b == b'\n').count() + 1), format!("invalid TOML: {e}")); return None; } };
    let Some(package) = doc.get("package").and_then(toml::Value::as_table) else { diagnostic(diagnostics, &display, line_of(&text, "[package]"), "workspace member must define [package]"); return None; };
    let Some(name) = package.get("name").and_then(toml::Value::as_str) else { diagnostic(diagnostics, &display, line_of(&text, "name"), "package.name must be a string"); return None; };
    let mut features = BTreeMap::new();
    if let Some(table) = doc.get("features").and_then(toml::Value::as_table) {
        for (feature, values) in table {
            let Some(values) = values.as_array() else { diagnostic(diagnostics, &display, line_of(&text, &format!("{feature} =")), format!("feature {feature} must be an array")); continue; };
            let mut entries = Vec::new();
            for value in values { if let Some(s) = value.as_str() { entries.push(s.to_owned()); } else { diagnostic(diagnostics, &display, line_of(&text, &format!("{feature} =")), format!("feature {feature} contains a non-string value")); } }
            features.insert(feature.clone(), entries);
        }
    }
    let mut deps = Vec::new();
    for table_name in ["dependencies", "build-dependencies", "dev-dependencies"] {
        if let Some(table) = doc.get(table_name).and_then(toml::Value::as_table) {
            for (alias, spec) in table {
                let (package, rel, optional, requested) = if let Some(version) = spec.as_str() {
                    diagnostic(diagnostics, &display, line_of(&text, &format!("{alias} =")), format!("unsupported registry dependency {alias} ({version})")); continue;
                } else if let Some(spec) = spec.as_table() {
                    let Some(rel) = spec.get("path").and_then(toml::Value::as_str) else { diagnostic(diagnostics, &display, line_of(&text, &format!("{alias} =")), format!("dependency {alias} has no path and cannot be resolved offline")); continue; };
                    let package = spec.get("package").and_then(toml::Value::as_str).unwrap_or(alias).to_owned();
                    let optional = spec.get("optional").and_then(toml::Value::as_bool).unwrap_or(false);
                    let requested = spec.get("features").and_then(toml::Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                    (package, rel.to_owned(), optional, requested)
                } else { diagnostic(diagnostics, &display, line_of(&text, &format!("{alias} =")), format!("unsupported dependency declaration for {alias}")); continue; };
                if rel_is_escaping(&rel) { diagnostic(diagnostics, &display, line_of(&text, &format!("{alias} =")), format!("dependency path escapes its manifest directory: {rel}")); continue; }
                deps.push(Dep { alias: alias.clone(), package, path: manifest.parent().unwrap_or(Path::new(".")).join(rel).join("Cargo.toml"), optional, features: requested, line: line_of(&text, &format!("{alias} =")) });
            }
        }
    }
    Some(Crate { name: name.into(), manifest: display, features, deps })
}
fn rel_is_escaping(path: &str) -> bool { Path::new(path).is_absolute() }
fn workspace_members(root: &Path, diagnostics: &mut Vec<Diagnostic>) -> Vec<PathBuf> {
    let manifest = root.join("Cargo.toml");
    let text = match fs::read_to_string(&manifest) { Ok(s) => s, Err(e) => { diagnostic(diagnostics, &manifest.to_string_lossy(), 1, format!("cannot read workspace manifest: {e}")); return vec![]; } };
    if text.len() as u64 > MAX_MANIFEST { diagnostic(diagnostics, &manifest.to_string_lossy(), 1, "workspace manifest exceeds 1 MiB limit"); return vec![]; }
    let doc: toml::Value = match text.parse() { Ok(v) => v, Err(e) => { diagnostic(diagnostics, &manifest.to_string_lossy(), 1, format!("invalid workspace TOML: {e}")); return vec![]; } };
    let Some(ws) = doc.get("workspace").and_then(toml::Value::as_table) else { diagnostic(diagnostics, &manifest.to_string_lossy(), 1, "expected [workspace]"); return vec![]; };
    let Some(members) = ws.get("members").and_then(toml::Value::as_array) else { diagnostic(diagnostics, &manifest.to_string_lossy(), line_of(&text, "members"), "workspace.members must be an array"); return vec![]; };
    let mut paths = Vec::new();
    for m in members { if let Some(m) = m.as_str() { if m.contains('*') || rel_is_escaping(m) { diagnostic(diagnostics, &manifest.to_string_lossy(), line_of(&text, "members"), format!("unsupported workspace member pattern or path {m}")); continue; } paths.push(root.join(m).join("Cargo.toml")); } else { diagnostic(diagnostics, &manifest.to_string_lossy(), line_of(&text, "members"), "workspace member must be a string"); } }
    paths.sort(); paths.dedup();
    if paths.len() > MAX_MEMBERS { diagnostic(diagnostics, &manifest.to_string_lossy(), 1, format!("workspace exceeds {MAX_MEMBERS} members")); paths.truncate(MAX_MEMBERS); }
    paths
}

fn analyze(root: &Path, selected: &[String]) -> Report {
    let mut diagnostics = Vec::new();
    let paths = workspace_members(root, &mut diagnostics);
    let mut crates = BTreeMap::<String, Crate>::new();
    let mut by_path = BTreeMap::<PathBuf, String>::new();
    for path in paths { if let Some(c) = parse_crate(&path, &mut diagnostics) { by_path.insert(path.canonicalize().unwrap_or(path), c.name.clone()); if crates.insert(c.name.clone(), c).is_some() { diagnostic(&mut diagnostics, "Cargo.toml", 1, "duplicate package name in workspace"); } } }
    let mut edges = Vec::new();
    for c in crates.values() { for d in &c.deps {
        let canonical = d.path.canonicalize().unwrap_or_else(|_| d.path.clone());
        if let Some(target) = by_path.get(&canonical) {
            edges.push(Edge { from: c.name.clone(), to: target.clone(), dependency: d.alias.clone(), optional: d.optional, manifest: c.manifest.clone(), line: d.line });
        } else { diagnostic(&mut diagnostics, &c.manifest, d.line, format!("path dependency {} does not resolve to a workspace member", d.alias)); }
    } }
    edges.sort_by(|a,b| (&a.from,&a.to,&a.dependency).cmp(&(&b.from,&b.to,&b.dependency)));
    let roots: Vec<String> = if selected.is_empty() { crates.keys().take(1).cloned().collect() } else { selected.to_vec() };
    let mut active = BTreeMap::<String, BTreeMap<String, String>>::new();
    let mut enabled_deps = BTreeSet::<(String,String)>::new();
    let mut queue = VecDeque::<(String,String,String)>::new();
    let request_feature = |pkg: &str, feat: &str, via: String, active: &mut BTreeMap<String,BTreeMap<String,String>>, queue: &mut VecDeque<(String,String,String)>| {
        if let Some(features) = crates.get(pkg).map(|c| &c.features) {
            if feat == "default" || features.contains_key(feat) {
                let map = active.entry(pkg.to_owned()).or_default();
                if !map.contains_key(feat) && map.len() < MAX_FEATURES { map.insert(feat.into(), via.clone()); queue.push_back((pkg.into(), feat.into(), via)); }
            }
        }
    };
    for name in &roots { if !crates.contains_key(name) { diagnostic(&mut diagnostics, "<arguments>", 1, format!("unknown selected root {name}")); continue; } request_feature(name, "default", format!("selected root {name}"), &mut active, &mut queue); }
    for name in &roots { if let Some(c) = crates.get(name) { for d in &c.deps { if !d.optional { enabled_deps.insert((name.clone(),d.alias.clone())); for f in &d.features { request_feature(&d.package,f,format!("{} dependency {} requests feature {f}", name,d.alias),&mut active,&mut queue); } } } } }
    for name in &roots { if let Some(c)=crates.get(name) { for d in &c.deps { if !d.optional { request_feature(&d.package,"default",format!("{name} dependency {} default feature",d.alias),&mut active,&mut queue); } } } }
    while let Some((pkg, feat, _)) = queue.pop_front() { if let Some(c) = crates.get(&pkg) { for value in c.features.get(&feat).cloned().unwrap_or_default() { if let Some(dep) = value.strip_prefix("dep:") { if c.deps.iter().any(|d| d.alias == dep) { enabled_deps.insert((pkg.clone(),dep.into())); } } else if let Some((alias,f)) = value.split_once('/') { if let Some(d) = c.deps.iter().find(|d| d.alias == alias) { enabled_deps.insert((pkg.clone(),alias.into())); request_feature(&d.package,f.trim_start_matches('?'),format!("{pkg}/{feat} enables {alias}/{f}"),&mut active,&mut queue); } else { request_feature(&pkg,alias,format!("{pkg}/{feat} activates {alias}"),&mut active,&mut queue); } } else if let Some(d) = c.deps.iter().find(|d| d.alias == value && d.optional) { enabled_deps.insert((pkg.clone(),d.alias.clone())); } else { request_feature(&pkg,&value,format!("{pkg}/{feat} enables {value}"),&mut active,&mut queue); } } } }
    while let Some((pkg, feat, via)) = queue.pop_front() {
        let Some(c) = crates.get(&pkg) else { continue; };
        let values = c.features.get(&feat).cloned().unwrap_or_default();
        for value in values {
            if let Some(dep) = value.strip_prefix("dep:") { if let Some(d) = c.deps.iter().find(|d| d.alias == dep) { enabled_deps.insert((pkg.clone(),d.alias.clone())); } else { diagnostic(&mut diagnostics,&c.manifest,1,format!("feature {feat} references unknown dependency {dep}")); } }
            else if let Some((alias, dependency_feature)) = value.split_once('/') {
                if let Some(d) = c.deps.iter().find(|d| d.alias == alias) { enabled_deps.insert((pkg.clone(),d.alias.clone())); request_feature(&d.package,dependency_feature.trim_start_matches('?'),format!("{pkg}/{feat} enables {alias}/{dependency_feature}"),&mut active,&mut queue); }
                else if let Some(local) = c.features.get(alias) { let _ = local; request_feature(&pkg,alias,format!("{pkg}/{feat} activates {alias}"),&mut active,&mut queue); }
            } else if let Some(d) = c.deps.iter().find(|d| d.alias == value && d.optional) { enabled_deps.insert((pkg.clone(),d.alias.clone())); }
            else { request_feature(&pkg,&value,format!("{pkg}/{feat} enables {value}"),&mut active,&mut queue); }
        }
        let _ = via;
    }
    // Propagate dependency defaults and explicitly requested dependency features after optional activation.
    loop {
        let before = active.values().map(BTreeMap::len).sum::<usize>();
        let deps: Vec<_> = enabled_deps.iter().cloned().collect();
        for (owner, alias) in deps { if let Some(c) = crates.get(&owner) { if let Some(d) = c.deps.iter().find(|d| d.alias == alias) { request_feature(&d.package,"default",format!("{owner} dependency {alias} default feature"),&mut active,&mut queue); for f in &d.features { request_feature(&d.package,f,format!("{owner} dependency {alias} requests feature {f}"),&mut active,&mut queue); } } } }
        while let Some((pkg, feat, _)) = queue.pop_front() { if let Some(c) = crates.get(&pkg) { for value in c.features.get(&feat).cloned().unwrap_or_default() { if let Some(dep) = value.strip_prefix("dep:") { if c.deps.iter().any(|d| d.alias == dep) { enabled_deps.insert((pkg.clone(),dep.into())); } } else if let Some((alias,f)) = value.split_once('/') { if let Some(d) = c.deps.iter().find(|d| d.alias == alias) { enabled_deps.insert((pkg.clone(),alias.into())); request_feature(&d.package,f.trim_start_matches('?'),format!("{pkg}/{feat} enables {alias}/{f}"),&mut active,&mut queue); } else { request_feature(&pkg,alias,format!("{pkg}/{feat} activates {alias}"),&mut active,&mut queue); } } else if let Some(d) = c.deps.iter().find(|d| d.alias == value && d.optional) { enabled_deps.insert((pkg.clone(),d.alias.clone())); } else { request_feature(&pkg,&value,format!("{pkg}/{feat} enables {value}"),&mut active,&mut queue); } } } }
        if active.values().map(BTreeMap::len).sum::<usize>() == before { break; }
    }
    let mut activated = Vec::new();
    for (name, features) in &active { for (feature, via) in features { activated.push(Activation { crate_name:name.clone(),feature:feature.clone(),via:via.clone() }); } }
    let mut reached = BTreeSet::new(); let mut todo: Vec<_> = roots.clone();
    while let Some(name) = todo.pop() { if reached.insert(name.clone()) { for e in edges.iter().filter(|e| e.from == name) { if !e.optional || enabled_deps.contains(&(name.clone(),e.dependency.clone())) { todo.push(e.to.clone()); } } } }
    let unreachable = crates.keys().filter(|n| !reached.contains(*n)).cloned().collect();
    let cycles = find_cycles(&crates, &edges);
    let mut hot = BTreeMap::<String,usize>::new();
    for e in &edges { if e.optional && enabled_deps.contains(&(e.from.clone(),e.dependency.clone())) { *hot.entry(e.from.clone()).or_default() += 1; } }
    let optional_hotspots = hot.into_iter().filter(|(_,n)| *n > 0).map(|(name,_)| name).collect();
    diagnostics.sort_by(|a,b| (&a.manifest,a.line,&a.message).cmp(&(&b.manifest,b.line,&b.message)));
    Report { version:1, roots, crates:crates.keys().cloned().collect(), edges, activated, cycles, unreachable, optional_hotspots, diagnostics }
}
fn find_cycles(crates: &BTreeMap<String,Crate>, edges: &[Edge]) -> Vec<Vec<String>> {
    fn visit(n: &str, edges: &[Edge], stack: &mut Vec<String>, done: &mut BTreeSet<String>, cycles: &mut BTreeSet<Vec<String>>) {
        if let Some(i) = stack.iter().position(|x| x == n) { let mut c = stack[i..].to_vec(); c.sort(); cycles.insert(c); return; }
        if done.contains(n) { return; } stack.push(n.into());
        for e in edges.iter().filter(|e| e.from == n) { visit(&e.to,edges,stack,done,cycles); }
        stack.pop(); done.insert(n.into());
    }
    let mut done=BTreeSet::new(); let mut cycles=BTreeSet::new();
    for n in crates.keys() { visit(n,edges,&mut Vec::new(),&mut done,&mut cycles); }
    cycles.into_iter().map(|mut c| { c.sort(); if let Some(first)=c.first().cloned(){ c.push(first); } c }).collect()
}
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut root = PathBuf::from("."); let mut roots=Vec::new(); let mut format="json".to_owned(); let mut i=0;
    while i<args.len() { match args[i].as_str() { "--manifest-path" => { i+=1; if i>=args.len(){ usage(); } let p=PathBuf::from(&args[i]); root=p.parent().unwrap_or(Path::new(".")).to_path_buf(); }, "--root" => { i+=1; if i>=args.len(){usage();} root=PathBuf::from(&args[i]); }, "--package" => { i+=1; if i>=args.len(){usage();} roots.push(args[i].clone()); }, "--format" => { i+=1; if i>=args.len(){usage();} format=args[i].clone(); }, "--help"|"-h" => { usage(); }, other => { eprintln!("unknown argument: {other}"); process::exit(2); } } i+=1; }
    let report=analyze(&root,&roots);
    let output=if format=="json" { serde_json::to_string_pretty(&report).unwrap() } else if format=="dot" { to_dot(&report) } else { eprintln!("format must be json or dot"); process::exit(2); };
    println!("{output}");
}
fn to_dot(r:&Report)->String { let mut s=String::from("digraph cargo {\n"); for n in &r.crates { s.push_str(&format!("  \"{}\";\n",n.replace('"',"\\\""))); } for e in &r.edges { s.push_str(&format!("  \"{}\" -> \"{}\" [label=\"{}{}\"];\n",e.from.replace('"',"\\\""),e.to.replace('"',"\\\""),e.dependency.replace('"',"\\\""),if e.optional {" (optional)"} else {""})); } s.push_str("}\n"); s }
fn usage()->! { eprintln!("Usage: cargo-feature-graph [--root DIR | --manifest-path Cargo.toml] [--package NAME]... [--format json|dot]"); process::exit(2) }

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture()->PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/ws") }
    #[test]
    fn closure_cycles_and_serialization_are_deterministic() {
        let report=analyze(&fixture(), &["app".into()]);
        let enabled: BTreeSet<_>=report.activated.iter().map(|a|(a.crate_name.as_str(),a.feature.as_str())).collect();
        assert!(enabled.contains(&("core-lib","fast")));
        assert!(enabled.contains(&("core-lib","std")));
        assert!(enabled.contains(&("adapter","serde")));
        assert_eq!(report.cycles, vec![vec!["cycle-a".to_string(),"cycle-b".to_string(),"cycle-a".to_string()]]);
        assert!(report.unreachable.contains(&"unused".to_string()));
        assert_eq!(serde_json::to_vec(&report).unwrap(),serde_json::to_vec(&analyze(&fixture(), &["app".into()])).unwrap());
        assert_eq!(to_dot(&report),to_dot(&analyze(&fixture(), &["app".into()])));
    }
}
