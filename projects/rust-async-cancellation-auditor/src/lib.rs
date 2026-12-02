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
    pub flow_location: usize,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub version: u32,
    pub files_analyzed: usize,
    pub nodes_visited: usize,
    pub findings: Vec<Finding>,
}

/// A compact event in an async function's bounded, source-ordered control-flow model.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FlowEvent {
    Await(Span),
    AcquireGuard {
        name: String,
        span: Span,
        scope: usize,
    },
    Mutation {
        name: String,
        span: Span,
    },
    ScopeEnd(usize),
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
    events: Vec<FlowEvent>,
    nodes: usize,
    max: usize,
    exceeded: bool,
    max_events: usize,
    next_scope: usize,
    scopes: Vec<usize>,
}
impl Analyzer<'_> {
    fn tick(&mut self) -> Result<(), Error> {
        self.nodes += 1;
        if self.nodes > self.max {
            self.exceeded = true;
            Err(Error::NodeLimit(self.max))
        } else {
            Ok(())
        }
    }
    fn record(&mut self, event: FlowEvent) {
        if self.events.len() < self.max_events {
            self.events.push(event);
        }
    }
    fn findings(&self) -> Vec<Finding> {
        let mut findings = Vec::new();
        let mut guards: Vec<(String, Span, usize)> = Vec::new();
        let mut mutations: Vec<(String, Span)> = Vec::new();
        for (location, event) in self.events.iter().enumerate() {
            match event {
                FlowEvent::Await(at) => {
                    for (name, source, _) in &guards {
                        findings.push(self.make_finding(
                            "ASYNC001",
                            "high",
                            format!("synchronous guard `{name}` is live across an await"),
                            at.clone(),
                            Some(source.clone()),
                            location,
                        ));
                    }
                    for (name, source) in &mutations {
                        findings.push(self.make_finding("ASYNC002", "medium", format!("side effect `{name}` may be partially complete when this future is cancelled"), at.clone(), Some(source.clone()), location));
                    }
                }
                FlowEvent::AcquireGuard { name, span, scope } => {
                    guards.push((name.clone(), span.clone(), *scope))
                }
                FlowEvent::Mutation { name, span } => mutations.push((name.clone(), span.clone())),
                FlowEvent::ScopeEnd(scope) => guards.retain(|(_, _, active)| active != scope),
            }
        }
        findings
    }
    fn make_finding(
        &self,
        rule: &str,
        confidence: &str,
        message: String,
        at: Span,
        resource: Option<Span>,
        location: usize,
    ) -> Finding {
        Finding {
            rule: rule.into(),
            confidence: confidence.into(),
            file: self.file.into(),
            function: self.function.clone(),
            message,
            await_span: at,
            resource_span: resource,
            flow_location: location,
        }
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
            self.record(FlowEvent::Await(span(a)));
        }
        if is_mutation(e) {
            let name = expr_text(e);
            self.record(FlowEvent::Mutation {
                name,
                span: span(e),
            });
        }
        visit::visit_expr(self, e)
    }
    fn visit_block(&mut self, b: &'ast syn::Block) {
        let scope = self.next_scope;
        self.next_scope += 1;
        self.scopes.push(scope);
        visit::visit_block(self, b);
        self.scopes.pop();
        self.record(FlowEvent::ScopeEnd(scope));
    }
    fn visit_local(&mut self, l: &'ast syn::Local) {
        let _ = self.tick();
        if let (Some(_init), syn::Pat::Type(p)) = (&l.init, &l.pat) {
            let ty = p.ty.to_token_stream().to_string();
            if is_sync_guard(&ty) {
                self.record(FlowEvent::AcquireGuard {
                    name: ty,
                    span: span(l),
                    scope: *self.scopes.last().unwrap_or(&0),
                });
            }
        } else if let Some(init) = &l.init {
            let text = init.expr.to_token_stream().to_string();
            if ["lock", "read", "write", "borrow_mut"]
                .iter()
                .any(|x| text.contains(x))
            {
                self.record(FlowEvent::AcquireGuard {
                    name: text,
                    span: span(l),
                    scope: *self.scopes.last().unwrap_or(&0),
                });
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
            events: Vec::new(),
            nodes: 0,
            max: limits.max_nodes.saturating_sub(nodes),
            exceeded: false,
            max_events: limits.max_nodes.saturating_sub(nodes),
            next_scope: 1,
            scopes: Vec::new(),
        };
        for item in &syntax.items {
            if let Item::Fn(fun) = item {
                if fun.sig.asyncness.is_some() {
                    a.function = fun.sig.ident.to_string();
                    a.events.clear();
                    a.next_scope = 1;
                    a.visit_block(&fun.block);
                    findings.extend(a.findings());
                }
            }
        }
        if a.exceeded {
            return Err(Error::NodeLimit(limits.max_nodes));
        }
        nodes += a.nodes;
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

    #[test]
    fn flow_locations_respect_guard_scope_and_node_bound() {
        let p = std::env::temp_dir().join(format!("flow-{}.rs", std::process::id()));
        fs::write(&p, "async fn f(m: &std::sync::Mutex<u8>) { { let g: std::sync::MutexGuard<'_, u8> = m.lock().unwrap(); wait().await; } wait().await; } async fn wait() {}").unwrap();
        let report = analyze_path(&p, Limits::default()).unwrap();
        let guards: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.rule == "ASYNC001")
            .collect();
        assert_eq!(guards.len(), 1);
        assert!(guards[0].flow_location > 0);
        assert!(matches!(
            analyze_path(
                &p,
                Limits {
                    max_files: 2,
                    max_nodes: 1
                }
            ),
            Err(Error::NodeLimit(1))
        ));
        let _ = fs::remove_file(p);
    }
}
