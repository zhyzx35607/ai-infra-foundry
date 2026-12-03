use serde::Serialize;
use std::{env, fs, process::ExitCode};
use syn::{spanned::Spanned, visit::Visit, Expr, ItemFn, Local, Stmt};

#[derive(Serialize)]
struct Finding {
    name: String,
    line: usize,
    scope: usize,
    guard_like: bool,
    confidence: &'static str,
    explanation: String,
}
#[derive(Serialize)]
struct Diagnostic { line: usize, message: String }
#[derive(Serialize)]
struct Report { findings: Vec<Finding>, diagnostics: Vec<Diagnostic> }

struct Auditor<'a> { source: &'a str, findings: Vec<Finding>, diagnostics: Vec<Diagnostic>, scope: usize }
impl<'ast> Visit<'ast> for Auditor<'_> {
    fn visit_item_fn(&mut self, f: &'ast ItemFn) {
        self.scope += 1;
        self.visit_block(&f.block);
        self.scope -= 1;
    }
    fn visit_block(&mut self, b: &'ast syn::Block) {
        self.scope += 1;
        for stmt in &b.stmts { self.visit_stmt(stmt); }
        self.scope -= 1;
    }
    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        match stmt {
            Stmt::Local(local) => self.local(local),
            Stmt::Expr(expr, _) => self.visit_expr(expr),
            Stmt::Item(_) | Stmt::Macro(_) => {
                if matches!(stmt, Stmt::Macro(_)) { self.diagnostics.push(Diagnostic { line: line(self.source, stmt.span().start().line), message: "macro expansion is not analyzed".into() }); }
            }
        }
    }
    fn visit_expr(&mut self, expr: &'ast Expr) {
        if let Expr::Call(call) = expr {
            if let Expr::Path(path) = &*call.func {
                if path.path.is_ident("drop") {
                    self.diagnostics.push(Diagnostic { line: line(self.source, expr.span().start().line), message: "explicit drop call changes the inferred release order".into() });
                }
            }
        }
        syn::visit::visit_expr(self, expr);
    }
}
impl Auditor<'_> {
    fn local(&mut self, l: &Local) {
        let pat = match &l.pat { syn::Pat::Ident(i) => i, _ => { self.diagnostics.push(Diagnostic { line: line(self.source, l.span().start().line), message: "destructuring binding has unsupported individual drop order".into() }); self.visit_local(l); return; } };
        let name = pat.ident.to_string();
        let ty = l.init.as_ref().map(|i| i.expr.to_token_stream_string()).unwrap_or_default();
        let guard_like = ["guard", "lock", "mutex", "rwlock", "read", "write", "borrow", "transaction"].iter().any(|s| name.to_lowercase().contains(s) || ty.to_lowercase().contains(s));
        let n = line(self.source, l.span().start().line);
        self.findings.push(Finding { name: name.clone(), line: n, scope: self.scope, guard_like, confidence: if guard_like { "medium" } else { "high" }, explanation: format!("`{name}` is released at scope exit in reverse declaration order; {}.", if guard_like { "its name or initializer suggests a guard/resource wrapper" } else { "type-specific destructor behavior is not inferred" }) });
        self.visit_local(l);
    }
}

trait Tokens { fn to_token_stream_string(&self) -> String; }
impl Tokens for Expr { fn to_token_stream_string(&self) -> String { quote_free(self) } }
fn quote_free(e: &Expr) -> String { format!("{:?}", e) }
fn line(src: &str, n: usize) -> usize { n.min(src.lines().count().max(1)) }
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1); let path = args.next().ok_or("usage: rust-drop-order-auditor [--json] <file.rs>")?;
    let json = path == "--json"; let file = if json { args.next().ok_or("missing Rust source path")? } else { path };
    let source = fs::read_to_string(&file).map_err(|e| format!("{file}: {e}"))?;
    let parsed = syn::parse_file(&source).map_err(|e| format!("parse error: {e}"))?;
    let mut a = Auditor { source: &source, findings: vec![], diagnostics: vec![], scope: 0 };
    for item in parsed.items { if let syn::Item::Fn(f) = item { a.visit_item_fn(&f); } }
    a.findings.reverse();
    if json { println!("{}", serde_json::to_string_pretty(&Report { findings: a.findings, diagnostics: a.diagnostics }).unwrap()); }
    else { for f in a.findings { println!("{}:{}: {}{} [{}] — {}", file, f.line, f.name, if f.guard_like { " (guard-like)" } else { "" }, f.confidence, f.explanation); } for d in a.diagnostics { eprintln!("{}:{}: note: {}", file, d.line, d.message); } }
    Ok(())
}
fn main() -> ExitCode { match run() { Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE } } }
