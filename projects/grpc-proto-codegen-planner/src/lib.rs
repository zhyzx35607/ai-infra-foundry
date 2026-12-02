use prost::Message;
use prost_types::{
    field_descriptor_proto::Type, DescriptorProto, FileDescriptorProto, FileDescriptorSet,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const MAX_DECLARATIONS: usize = 500_000;

#[derive(Debug, Serialize)]
pub struct Plan {
    pub files: Vec<FileNode>,
    pub symbols: Vec<Symbol>,
    pub diagnostics: Vec<Diagnostic>,
    pub cycles: Vec<Vec<String>>,
    pub rebuild: Option<RebuildPlan>,
}

#[derive(Debug, Serialize)]
pub struct FileNode {
    pub path: String,
    pub dependencies: Vec<String>,
    pub dependents: Vec<String>,
    pub services: Vec<String>,
}
#[derive(Debug, Serialize)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub file: String,
}
#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub source: String,
    pub reference: String,
    pub message: String,
}
#[derive(Debug, Serialize)]
pub struct RebuildPlan {
    pub changed: Vec<String>,
    pub affected_files: Vec<String>,
    pub affected_services: Vec<String>,
}

pub fn decode(bytes: &[u8]) -> Result<FileDescriptorSet, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {} byte limit", MAX_INPUT_BYTES));
    }
    FileDescriptorSet::decode(bytes).map_err(|e| format!("invalid FileDescriptorSet: {e}"))
}

pub fn analyze(set: &FileDescriptorSet, changed: &[String]) -> Result<Plan, String> {
    if set.file.len() > MAX_FILES {
        return Err(format!("descriptor set exceeds {MAX_FILES} files"));
    }
    let mut files = BTreeMap::<String, &FileDescriptorProto>::new();
    for f in &set.file {
        let name = f
            .name
            .as_deref()
            .ok_or("descriptor file has no name")?
            .to_owned();
        if files.insert(name.clone(), f).is_some() {
            return Err(format!("duplicate descriptor file: {name}"));
        }
    }
    let mut symbols = BTreeMap::<String, (String, String)>::new();
    let mut diag = Vec::new();
    let mut decls = 0usize;
    for (path, file) in &files {
        let package = file.package.as_deref().unwrap_or("");
        for m in &file.message_type {
            collect_message(m, package, path, &mut symbols, &mut decls)?;
        }
        for e in &file.enum_type {
            decls += 1;
            check_limit(decls)?;
            let name = qualified(package, e.name.as_deref().unwrap_or(""));
            insert_symbol(&mut symbols, name, "enum", path)?;
        }
        for s in &file.service {
            decls += 1;
            check_limit(decls)?;
            let name = qualified(package, s.name.as_deref().unwrap_or(""));
            insert_symbol(&mut symbols, name, "service", path)?;
        }
    }
    let mut edges = BTreeMap::<String, BTreeSet<String>>::new();
    let mut services_by_file = BTreeMap::<String, BTreeSet<String>>::new();
    for (path, f) in &files {
        let deps: BTreeSet<String> = f.dependency.iter().cloned().collect();
        for dep in &deps {
            if !files.contains_key(dep) {
                diag.push(Diagnostic {
                    code: "missing_import".into(),
                    source: path.clone(),
                    reference: dep.clone(),
                    message: format!("import '{dep}' is not present in descriptor set"),
                });
            }
        }
        edges.insert(path.clone(), deps);
        let package = f.package.as_deref().unwrap_or("");
        for service in &f.service {
            let service_name = qualified(package, service.name.as_deref().unwrap_or(""));
            services_by_file
                .entry(path.clone())
                .or_default()
                .insert(service_name.clone());
            for method in &service.method {
                for ty in [method.input_type.as_deref(), method.output_type.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    if let Some((kind, _)) = resolve_symbol(ty, package, &symbols) {
                        if kind != "message" {
                            diag.push(Diagnostic {
                                code: "invalid_method_type".into(),
                                source: path.clone(),
                                reference: ty.into(),
                                message: format!(
                                    "method type '{ty}' resolves to {kind}, expected message"
                                ),
                            });
                        }
                    } else {
                        diag.push(Diagnostic {
                            code: "unresolved_type".into(),
                            source: path.clone(),
                            reference: ty.into(),
                            message: format!("method type '{ty}' does not resolve to a message"),
                        });
                    }
                }
            }
        }
        let mut refs = Vec::new();
        for m in &f.message_type {
            gather_field_types(m, &mut refs);
        }
        for ty in refs {
            if resolve_symbol(&ty, package, &symbols).is_none() {
                diag.push(Diagnostic {
                    code: "unresolved_type".into(),
                    source: path.clone(),
                    reference: ty.clone(),
                    message: format!("field type '{ty}' does not resolve"),
                });
            }
        }
    }
    diag.sort_by(|a, b| {
        (&a.source, &a.code, &a.reference).cmp(&(&b.source, &b.code, &b.reference))
    });
    let cycles = find_cycles(&edges);
    let mut dependents = BTreeMap::<String, BTreeSet<String>>::new();
    for (file, deps) in &edges {
        for dep in deps {
            if files.contains_key(dep) {
                dependents
                    .entry(dep.clone())
                    .or_default()
                    .insert(file.clone());
            }
        }
    }
    let mut nodes = Vec::new();
    for path in files.keys() {
        nodes.push(FileNode {
            path: path.clone(),
            dependencies: edges[path]
                .iter()
                .filter(|d| files.contains_key(*d))
                .cloned()
                .collect(),
            dependents: dependents
                .get(path)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            services: services_by_file
                .get(path)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect(),
        });
    }
    let rebuild = if changed.is_empty() {
        None
    } else {
        let mut affected = BTreeSet::new();
        let mut q = VecDeque::new();
        for c in changed {
            if !files.contains_key(c) {
                return Err(format!("changed file not found: {c}"));
            }
            if affected.insert(c.clone()) {
                q.push_back(c.clone());
            }
        }
        while let Some(current) = q.pop_front() {
            for dependent in dependents.get(&current).into_iter().flatten() {
                if affected.insert(dependent.clone()) {
                    q.push_back(dependent.clone());
                }
            }
        }
        let affected_services = affected
            .iter()
            .flat_map(|f| services_by_file.get(f).into_iter().flatten().cloned())
            .collect();
        Some(RebuildPlan {
            changed: changed
                .iter()
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            affected_files: affected.into_iter().collect(),
            affected_services,
        })
    };
    let symbols = symbols
        .into_iter()
        .map(|(name, (kind, file))| Symbol { name, kind, file })
        .collect();
    Ok(Plan {
        files: nodes,
        symbols,
        diagnostics: diag,
        cycles,
        rebuild,
    })
}

fn check_limit(n: usize) -> Result<(), String> {
    if n > MAX_DECLARATIONS {
        Err(format!(
            "descriptor set exceeds {MAX_DECLARATIONS} declarations"
        ))
    } else {
        Ok(())
    }
}
fn qualified(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.trim_start_matches('.').to_owned()
    } else {
        format!(
            "{}.{}",
            prefix.trim_matches('.'),
            name.trim_start_matches('.')
        )
    }
}
fn insert_symbol(
    out: &mut BTreeMap<String, (String, String)>,
    name: String,
    kind: &str,
    file: &str,
) -> Result<(), String> {
    if name.is_empty() {
        return Ok(());
    }
    if out
        .insert(name.clone(), (kind.into(), file.into()))
        .is_some()
    {
        return Err(format!("duplicate symbol: {name}"));
    }
    Ok(())
}
fn collect_message(
    m: &DescriptorProto,
    prefix: &str,
    file: &str,
    out: &mut BTreeMap<String, (String, String)>,
    count: &mut usize,
) -> Result<(), String> {
    *count += 1;
    check_limit(*count)?;
    let name = qualified(prefix, m.name.as_deref().unwrap_or(""));
    insert_symbol(out, name.clone(), "message", file)?;
    for e in &m.enum_type {
        *count += 1;
        check_limit(*count)?;
        insert_symbol(
            out,
            qualified(&name, e.name.as_deref().unwrap_or("")),
            "enum",
            file,
        )?;
    }
    for n in &m.nested_type {
        collect_message(n, &name, file, out, count)?;
    }
    Ok(())
}
fn gather_field_types(m: &DescriptorProto, out: &mut Vec<String>) {
    for f in &m.field {
        if f.r#type
            .and_then(|t| Type::try_from(t).ok())
            .is_some_and(|t| matches!(t, Type::Message | Type::Group | Type::Enum))
        {
            if let Some(name) = &f.type_name {
                out.push(name.clone());
            }
        }
    }
    for n in &m.nested_type {
        gather_field_types(n, out);
    }
}
fn resolve_symbol<'a>(
    ty: &str,
    package: &str,
    symbols: &'a BTreeMap<String, (String, String)>,
) -> Option<&'a (String, String)> {
    let clean = ty.trim_start_matches('.');
    if ty.starts_with('.') {
        return symbols.get(clean);
    }
    let mut scope = package.to_owned();
    loop {
        let candidate = qualified(&scope, clean);
        if let Some(found) = symbols.get(&candidate) {
            return Some(found);
        }
        if let Some((head, _)) = scope.rsplit_once('.') {
            scope = head.to_owned();
        } else if !scope.is_empty() {
            scope.clear();
        } else {
            break;
        }
    }
    symbols.get(clean)
}
fn find_cycles(edges: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    fn visit(
        n: &str,
        edges: &BTreeMap<String, BTreeSet<String>>,
        marks: &mut BTreeMap<String, u8>,
        stack: &mut Vec<String>,
        cycles: &mut BTreeSet<Vec<String>>,
    ) {
        marks.insert(n.into(), 1);
        stack.push(n.into());
        for next in edges
            .get(n)
            .into_iter()
            .flatten()
            .filter(|x| edges.contains_key(*x))
        {
            match marks.get(next).copied().unwrap_or(0) {
                0 => visit(next, edges, marks, stack, cycles),
                1 => {
                    if let Some(i) = stack.iter().position(|x| x == next) {
                        let mut cycle = stack[i..].to_vec();
                        cycle.sort();
                        cycles.insert(cycle);
                    }
                }
                _ => {}
            }
        }
        stack.pop();
        marks.insert(n.into(), 2);
    }
    let mut marks = BTreeMap::new();
    let mut stack = Vec::new();
    let mut cycles = BTreeSet::new();
    for n in edges.keys() {
        if marks.get(n).copied().unwrap_or(0) == 0 {
            visit(n, edges, &mut marks, &mut stack, &mut cycles);
        }
    }
    cycles.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost_types::{MethodDescriptorProto, ServiceDescriptorProto};
    #[test]
    fn reports_import_graph_and_transitive_service_impact() {
        let set = FileDescriptorSet {
            file: vec![
                FileDescriptorProto {
                    name: Some("base.proto".into()),
                    package: Some("p".into()),
                    message_type: vec![DescriptorProto {
                        name: Some("Req".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                FileDescriptorProto {
                    name: Some("api.proto".into()),
                    package: Some("p".into()),
                    dependency: vec!["base.proto".into()],
                    service: vec![ServiceDescriptorProto {
                        name: Some("Api".into()),
                        method: vec![MethodDescriptorProto {
                            name: Some("Call".into()),
                            input_type: Some(".p.Req".into()),
                            output_type: Some(".p.Req".into()),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
        };
        let result = analyze(&set, &["base.proto".into()]).unwrap();
        let impact = result.rebuild.unwrap();
        assert_eq!(impact.affected_files, vec!["api.proto", "base.proto"]);
        assert_eq!(impact.affected_services, vec!["p.Api"]);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    }
    #[test]
    fn rejects_truncated_and_oversized_inputs() {
        assert!(decode(&[0x0a, 0x05, 0x01]).is_err());
        let huge = vec![0; MAX_INPUT_BYTES + 1];
        assert!(decode(&huge).unwrap_err().contains("byte limit"));
    }
}
