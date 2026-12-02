use quote::ToTokens;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use syn::spanned::Spanned;
use syn::{visit::Visit, GenericArgument, Type};

const MAX_FILES: usize = 2_000;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub line: usize,
    pub column: usize,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub rank: usize,
    pub category: String,
    pub subject: String,
    pub estimated_instantiations: usize,
    pub uncertainty: bool,
    pub location: Location,
    pub evidence_paths: Vec<String>,
    pub rationale: String,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CrateEstimate {
    pub files_scanned: usize,
    pub generic_functions: usize,
    pub generic_types: usize,
    pub estimated_function_instantiations: usize,
    pub uncertain_sites: usize,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub schema_version: u32,
    pub limitations: Vec<String>,
    pub aggregate: CrateEstimate,
    pub findings: Vec<Finding>,
}

#[derive(Clone)]
struct GenericDecl {
    name: String,
    params: Vec<String>,
    loc: Location,
    kind: String,
}
#[derive(Clone)]
struct Call {
    path: String,
    args: Vec<String>,
    loc: Location,
    uncertain: bool,
}

pub fn analyze(root: &Path) -> Result<Report, String> {
    if !root.exists() {
        return Err(format!("input does not exist: {}", root.display()));
    }
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();
    let mut decls = Vec::new();
    let mut calls = Vec::new();
    let mut nested = Vec::new();
    let mut uncertain = Vec::new();
    for file in &files {
        let src = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let syntax =
            syn::parse_file(&src).map_err(|e| format!("{}: parse error: {e}", file.display()))?;
        let rel = relative(root, file);
        let mut collector = Collector {
            file: rel.clone(),
            decls: &mut decls,
            calls: &mut calls,
            nested: &mut nested,
            uncertain: &mut uncertain,
        };
        collector.visit_file(&syntax);
    }
    decls.sort_by(|a, b| {
        (&a.name, &a.loc.file, a.loc.line).cmp(&(&b.name, &b.loc.file, b.loc.line))
    });
    calls.sort_by(|a, b| {
        (&a.loc.file, a.loc.line, a.loc.column, &a.path).cmp(&(
            &b.loc.file,
            b.loc.line,
            b.loc.column,
            &b.path,
        ))
    });
    let by_name: BTreeMap<String, GenericDecl> = decls
        .iter()
        .filter(|d| d.kind == "function")
        .map(|d| (d.name.clone(), d.clone()))
        .collect();
    let mut uses: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    let mut findings = Vec::new();
    for call in &calls {
        let name = call
            .path
            .split("::<")
            .next()
            .unwrap_or(&call.path)
            .rsplit("::")
            .next()
            .unwrap_or(&call.path);
        if let Some(decl) = by_name.get(name) {
            if call.args.len() == decl.params.len() && !call.args.is_empty() {
                let key = call.args.join(", ");
                uses.entry(decl.name.clone())
                    .or_default()
                    .entry(key.clone())
                    .or_default()
                    .push(format!(
                        "{}:{}:{} calls {}::<{}>",
                        call.loc.file,
                        call.loc.line,
                        call.loc.column,
                        call.path.split("::<").next().unwrap_or(&call.path),
                        key
                    ));
            } else if call.uncertain || call.args.is_empty() {
                findings.push(Finding { rank: 0, category:"unresolved_call".into(), subject:call.path.clone(), estimated_instantiations:1, uncertainty:true, location:call.loc.clone(), evidence_paths:vec![format!("{}:{}:{} generic arguments unavailable",call.loc.file,call.loc.line,call.loc.column)], rationale:"Call resolution or inferred generic arguments are unavailable to this syntax-only analyzer.".into() });
            }
        }
    }
    let mut total = 0;
    for d in decls.iter().filter(|d| d.kind == "function") {
        let inst = uses.get(&d.name).map_or(0, |m| m.len());
        total += inst;
        if inst > 0 {
            let paths = uses[&d.name]
                .values()
                .flatten()
                .cloned()
                .collect::<Vec<_>>();
            findings.push(Finding {rank:0,category:"generic_expansion".into(),subject:d.name.clone(),estimated_instantiations:inst,uncertainty:false,location:d.loc.clone(),evidence_paths:paths,rationale:format!("{} distinct explicit concrete argument set(s) observed across recognized call sites.",inst)});
        }
    }
    for (subject, loc, path) in nested {
        findings.push(Finding {rank:0,category:"nested_generic_type".into(),subject,estimated_instantiations:1,uncertainty:false,location:loc,evidence_paths:vec![path],rationale:"Nested generic type syntax can increase layout and trait/codegen work; count is a structural signal, not a compiler instance count.".into()});
    }
    for (subject, loc, path) in uncertain {
        findings.push(Finding {
            rank: 0,
            category: "macro_or_unresolved".into(),
            subject,
            estimated_instantiations: 1,
            uncertainty: true,
            location: loc,
            evidence_paths: vec![path],
            rationale:
                "Macro expansion and name/type resolution are intentionally not performed offline."
                    .into(),
        });
    }
    findings.sort_by(|a, b| {
        b.estimated_instantiations
            .cmp(&a.estimated_instantiations)
            .then_with(|| a.category.cmp(&b.category))
            .then_with(|| a.location.file.cmp(&b.location.file))
            .then_with(|| a.location.line.cmp(&b.location.line))
            .then_with(|| a.subject.cmp(&b.subject))
    });
    for (i, f) in findings.iter_mut().enumerate() {
        f.rank = i + 1;
    }
    let types = decls.iter().filter(|d| d.kind == "type").count();
    let funcs = decls.iter().filter(|d| d.kind == "function").count();
    let uncertain_sites = findings.iter().filter(|f| f.uncertainty).count();
    Ok(Report {schema_version:1, limitations:vec!["Estimates are source-level heuristics; no rustc, Cargo metadata, macro expansion, trait solving, or binary inspection is used.".into(),"Explicit turbofish and syntactically explicit type arguments are counted; inferred arguments and cross-crate resolution may be missed.".into(),"Function names are matched by their final path segment, so shadowing and overload-like ambiguity can produce false associations.".into()],aggregate:CrateEstimate{files_scanned:files.len(),generic_functions:funcs,generic_types:types,estimated_function_instantiations:total,uncertain_sites},findings})
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if out.len() >= MAX_FILES {
        return Err(format!("file limit of {MAX_FILES} exceeded"));
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for ent in entries {
        let ent = ent.map_err(|e| e.to_string())?;
        let p = ent.path();
        let ty = ent.file_type().map_err(|e| e.to_string())?;
        if ty.is_symlink() {
            continue;
        }
        if ty.is_dir() {
            if ent.file_name() != "target" && ent.file_name() != ".git" {
                walk(root, &p, out)?;
            }
        } else if ty.is_file() && p.extension().is_some_and(|x| x == "rs") {
            let md = ent.metadata().map_err(|e| e.to_string())?;
            if md.len() > MAX_FILE_BYTES {
                continue;
            }
            out.push(p);
            if out.len() > MAX_FILES {
                return Err(format!(
                    "file limit of {MAX_FILES} exceeded under {}",
                    root.display()
                ));
            }
        }
    }
    Ok(())
}
fn relative(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}
fn location(file: &str, span: proc_macro2::Span) -> Location {
    let s = span.start();
    Location {
        file: file.into(),
        line: s.line,
        column: s.column + 1,
    }
}
fn ty_string(t: &Type) -> String {
    quote_type(t)
}
fn quote_type(t: &Type) -> String {
    use quote::ToTokens;
    t.to_token_stream().to_string()
}
struct Collector<'a> {
    file: String,
    decls: &'a mut Vec<GenericDecl>,
    calls: &'a mut Vec<Call>,
    nested: &'a mut Vec<(String, Location, String)>,
    uncertain: &'a mut Vec<(String, Location, String)>,
}
impl<'ast> Visit<'ast> for Collector<'_> {
    fn visit_item_fn(&mut self, n: &'ast syn::ItemFn) {
        if !n.sig.generics.params.is_empty() {
            self.decls.push(GenericDecl {
                name: n.sig.ident.to_string(),
                params: n
                    .sig
                    .generics
                    .params
                    .iter()
                    .filter_map(|p| {
                        if let syn::GenericParam::Type(t) = p {
                            Some(t.ident.to_string())
                        } else {
                            None
                        }
                    })
                    .collect(),
                loc: location(&self.file, n.sig.ident.span()),
                kind: "function".into(),
            });
        }
        syn::visit::visit_item_fn(self, n);
    }
    fn visit_item_struct(&mut self, n: &'ast syn::ItemStruct) {
        if !n.generics.params.is_empty() {
            self.decls.push(GenericDecl {
                name: n.ident.to_string(),
                params: vec![],
                loc: location(&self.file, n.ident.span()),
                kind: "type".into(),
            });
        }
        syn::visit::visit_item_struct(self, n);
    }
    fn visit_item_enum(&mut self, n: &'ast syn::ItemEnum) {
        if !n.generics.params.is_empty() {
            self.decls.push(GenericDecl {
                name: n.ident.to_string(),
                params: vec![],
                loc: location(&self.file, n.ident.span()),
                kind: "type".into(),
            });
        }
        syn::visit::visit_item_enum(self, n);
    }
    fn visit_expr_call(&mut self, n: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = n.func.as_ref() {
            let args: Vec<String> = p
                .path
                .segments
                .last()
                .and_then(|segment| match &segment.arguments {
                    syn::PathArguments::AngleBracketed(a) => Some(
                        a.args
                            .iter()
                            .filter_map(|arg| match arg {
                                GenericArgument::Type(t) => Some(ty_string(t)),
                                _ => None,
                            })
                            .collect(),
                    ),
                    _ => None,
                })
                .unwrap_or_default();
            self.calls.push(Call {
                path: p.path.to_token_stream().to_string().replace(' ', ""),
                uncertain: args.is_empty(),
                args,
                loc: location(&self.file, n.span()),
            });
        }
        syn::visit::visit_expr_call(self, n);
    }
    fn visit_expr_method_call(&mut self, n: &'ast syn::ExprMethodCall) {
        let args: Vec<String> = n
            .turbofish
            .as_ref()
            .map(|a| {
                a.args
                    .iter()
                    .filter_map(|x| {
                        if let GenericArgument::Type(t) = x {
                            Some(ty_string(t))
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.calls.push(Call {
            path: n.method.to_string(),
            uncertain: args.is_empty(),
            args,
            loc: location(&self.file, n.span()),
        });
        syn::visit::visit_expr_method_call(self, n);
    }
    fn visit_expr_macro(&mut self, n: &'ast syn::ExprMacro) {
        self.uncertain.push((
            n.mac.path.to_token_stream().to_string(),
            location(&self.file, n.span()),
            format!(
                "{}:{}:{} macro invocation",
                self.file,
                location(&self.file, n.span()).line,
                location(&self.file, n.span()).column
            ),
        ));
        syn::visit::visit_expr_macro(self, n);
    }
    fn visit_type_path(&mut self, n: &'ast syn::TypePath) {
        let segments = n
            .path
            .segments
            .iter()
            .filter_map(|s| {
                if let syn::PathArguments::AngleBracketed(a) = &s.arguments {
                    Some((
                        s.ident.to_string(),
                        a.args.len(),
                        a.args
                            .iter()
                            .any(|x| matches!(x, GenericArgument::Type(Type::Path(_)))),
                    ))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        if segments.len() > 1 {
            let s = segments
                .iter()
                .map(|x| format!("{}<{} args>", x.0, x.1))
                .collect::<Vec<_>>()
                .join(" -> ");
            self.nested.push((
                s.clone(),
                location(&self.file, n.span()),
                format!(
                    "{}:{}:{} nested type {s}",
                    self.file,
                    location(&self.file, n.span()).line,
                    location(&self.file, n.span()).column
                ),
            ));
        }
        syn::visit::visit_type_path(self, n);
    }
}

pub fn render_text(report: &Report) -> String {
    let mut out=format!("Rust monomorphization estimate (schema {})\nFiles: {}; generic functions: {}; generic types: {}; estimated function instantiations: {}; uncertain sites: {}\n",report.schema_version,report.aggregate.files_scanned,report.aggregate.generic_functions,report.aggregate.generic_types,report.aggregate.estimated_function_instantiations,report.aggregate.uncertain_sites);
    for f in &report.findings {
        out.push_str(&format!(
            "#{:03} {} {} ~= {}{} at {}:{}:{}\n  {}\n",
            f.rank,
            f.category,
            f.subject,
            f.estimated_instantiations,
            if f.uncertainty { " (uncertain)" } else { "" },
            f.location.file,
            f.location.line,
            f.location.column,
            f.rationale
        ));
        for e in &f.evidence_paths {
            out.push_str(&format!("  evidence: {e}\n"));
        }
    }
    for l in &report.limitations {
        out.push_str(&format!("limitation: {l}\n"));
    }
    out
}
