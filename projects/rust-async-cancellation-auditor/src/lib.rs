use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};
use syn::{
    spanned::Spanned,
    visit::{self, Visit},
    Expr, Item,
};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_files: usize,
    pub max_nodes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_files: 256,
            max_nodes: 100_000,
        }
    }
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub rule: String,
    pub confidence: String,
    pub file: String,
    pub function: String,
    pub message: String,
    pub await_span: Span,
    pub resource_span: Option<Span>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub version: u32,
    pub files_analyzed: usize,
    pub nodes_visited: usize,
    pub findings: Vec<Finding>,
}
#[derive(Debug)]
pub enum Error {
    Io(String),
    Parse { file: String, message: String },
    FileLimit(usize),
    NodeLimit(usize),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Parse { file, message } => write!(f, "{file}: {message}"),
            Self::FileLimit(n) => write!(f, "file limit exceeded ({n})"),
            Self::NodeLimit(n) => write!(f, "syntax node limit exceeded ({n})"),
        }
    }
}
impl std::error::Error for Error {}

fn span<T: Spanned>(v: &T) -> Span {
    let s = v.span();
    Span {
        start: s.start().column,
        end: s.end().column,
    }
}
fn expr_text(e: &Expr) -> String {
    match e {
        Expr::Path(p) => p
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::"),
        Expr::Call(c) => expr_text(&c.func),
        Expr::MethodCall(m) => m.method.to_string(),
        Expr::Reference(r) => expr_text(&r.expr),
        Expr::Paren(p) => expr_text(&p.expr),
        _ => String::new(),
    }
}
fn is_sync_guard(ty: &str) -> bool {
    [
        "MutexGuard",
        "RwLockReadGuard",
        "RwLockWriteGuard",
        "RefMut",
        "Ref",
    ]
    .iter()
    .any(|x| ty.contains(x))
}
fn is_mutation(e: &Expr) -> bool {
    match e {
        Expr::MethodCall(m) => [
            "insert", "remove", "push", "pop", "append", "extend", "clear", "send", "write", "set",
            "commit",
        ]
        .contains(&m.method.to_string().as_str()),
        Expr::Assign(_) => true,
        Expr::Call(c) => expr_text(&c.func).ends_with("commit"),
        _ => false,
    }
}
struct Analyzer<'a> {
    file: &'a str,
    function: String,
    findings: Vec<Finding>,
    nodes: usize,
    max: usize,
    guards: Vec<(String, Span)>,
    pending: Vec<(String, Span)>,
}
impl Analyzer<'_> {
    fn tick(&mut self) -> Result<(), Error> {
        self.nodes += 1;
        if self.nodes > self.max {
            Err(Error::NodeLimit(self.max))
        } else {
            Ok(())
        }
    }
    fn add(&mut self, rule: &str, confidence: &str, msg: String, at: Span, resource: Option<Span>) {
        self.findings.push(Finding {
            rule: rule.into(),
            confidence: confidence.into(),
            file: self.file.into(),
            function: self.function.clone(),
            message: msg,
            await_span: at,
            resource_span: resource,
        });
    }
}
impl<'ast> Visit<'ast> for Analyzer<'_> {
    fn visit_item_fn(&mut self, n: &'ast syn::ItemFn) {
        let _ = self.tick();
        visit::visit_item_fn(self, n)
    }
    fn visit_expr(&mut self, e: &'ast Expr) {
        let _ = self.tick();
        if let Expr::Await(a) = e {
            let at = span(a);
            for (name, sp) in self.guards.clone() {
                self.add(
                    "ASYNC001",
                    "high",
                    format!("synchronous guard `{name}` is live across an await"),
                    at.clone(),
                    Some(sp),
                );
            }
            for (what, sp) in self.pending.clone() {
                self.add("ASYNC002","medium",format!("side effect `{what}` may be partially complete when this future is cancelled"),at.clone(),Some(sp));
            }
        }
        if is_mutation(e) {
            let name = expr_text(e);
            self.pending.push((name, span(e)));
        }
        visit::visit_expr(self, e)
    }
    fn visit_block(&mut self, b: &'ast syn::Block) {
        let old = self.guards.len();
        visit::visit_block(self, b);
        self.guards.truncate(old);
    }
    fn visit_local(&mut self, l: &'ast syn::Local) {
        let _ = self.tick();
        if let (Some(_init), syn::Pat::Type(p)) = (&l.init, &l.pat) {
            let ty = p.ty.to_token_stream().to_string();
            if is_sync_guard(&ty) {
                self.guards.push((ty, span(l)));
            }
        } else if let Some(init) = &l.init {
            let text = init.expr.to_token_stream().to_string();
            if ["lock", "read", "write", "borrow_mut"]
                .iter()
                .any(|x| text.contains(x))
            {
                self.guards.push((text, span(l)));
            }
        }
        visit::visit_local(self, l)
    }
}
use quote::ToTokens;
fn walk(path: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    for e in fs::read_dir(path).map_err(|e| Error::Io(e.to_string()))? {
        let e = e.map_err(|e| Error::Io(e.to_string()))?;
        let p = e.path();
        if p.is_dir() {
            walk(&p, out)?
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p)
        }
    }
    Ok(())
}
pub fn analyze_path(path: &Path, limits: Limits) -> Result<Report, Error> {
    let mut files = Vec::new();
    if path.is_file() {
        files.push(path.to_path_buf())
    } else {
        walk(path, &mut files)?
    }
    files.sort();
    if files.len() > limits.max_files {
        return Err(Error::FileLimit(limits.max_files));
    }
    let mut findings = Vec::new();
    let mut nodes = 0;
    for file in &files {
        let src = fs::read_to_string(file).map_err(|e| Error::Io(e.to_string()))?;
        let syntax = syn::parse_file(&src).map_err(|e| Error::Parse {
            file: file.display().to_string(),
            message: e.to_string(),
        })?;
        let label = file.display().to_string();
        let mut a = Analyzer {
            file: &label,
            function: String::new(),
            findings: Vec::new(),
            nodes: 0,
            max: limits.max_nodes.saturating_sub(nodes),
            guards: Vec::new(),
            pending: Vec::new(),
        };
        for item in &syntax.items {
            if let Item::Fn(fun) = item {
                if fun.sig.asyncness.is_some() {
                    a.function = fun.sig.ident.to_string();
                    a.pending.clear();
                    a.guards.clear();
                    a.visit_block(&fun.block);
                }
            }
        }
        nodes += a.nodes;
        findings.extend(a.findings);
    }
    findings.sort_by(|a, b| {
        (&a.file, &a.function, a.await_span.start, &a.rule).cmp(&(
            &b.file,
            &b.function,
            b.await_span.start,
            &b.rule,
        ))
    });
    Ok(Report {
        version: 1,
        files_analyzed: files.len(),
        nodes_visited: nodes,
        findings,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catches_guard_and_mutation_at_await() {
        let p = std::env::temp_dir().join(format!("cancellation-{}.rs", std::process::id()));
        fs::write(&p,"async fn f(m: &std::sync::Mutex<Vec<u8>>) { let mut g = m.lock().unwrap(); g.push(1); other().await; } async fn other() {} ").unwrap();
        let r = analyze_path(&p, Limits::default()).unwrap();
        let _ = fs::remove_file(p);
        assert!(r.findings.iter().any(|x| x.rule == "ASYNC001"));
        assert!(r.findings.iter().any(|x| x.rule == "ASYNC002"));
    }
}
