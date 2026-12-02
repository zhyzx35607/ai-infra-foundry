use serde::Serialize;
use syn::{spanned::Spanned, visit::Visit, Expr, ExprCall, ExprMethodCall};

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub path: String,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub severity: String,
    pub confidence: f32,
    pub kind: String,
    pub message: String,
    pub evidence: Vec<String>,
}
#[derive(Debug, Clone)]
pub struct Config {
    pub default_capacity: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            default_capacity: 64,
        }
    }
}

struct Analyzer<'a> {
    path: &'a str,
    findings: Vec<Finding>,
}
fn call_name(c: &ExprCall) -> Option<String> {
    if let Expr::Path(p) = &*c.func {
        Some(
            p.path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::"),
        )
    } else {
        None
    }
}
impl<'a> Analyzer<'a> {
    fn finding(
        &mut self,
        span: proc_macro2::Span,
        kind: &str,
        message: String,
        evidence: Vec<String>,
        confidence: f32,
    ) {
        let s = span.start();
        let e = span.end();
        self.findings.push(Finding {
            path: self.path.into(),
            line: s.line,
            column: s.column + 1,
            end_line: e.line,
            end_column: e.column + 1,
            severity: "warning".into(),
            confidence,
            kind: kind.into(),
            message,
            evidence,
        });
    }
    fn inspect_call(&mut self, c: &ExprCall) {
        let Some(name) = call_name(c) else { return };
        let is_unbounded = name.ends_with("::unbounded")
            || name.ends_with("::unbounded_channel")
            || name == "unbounded";
        if is_unbounded {
            let fn_name = name.rsplit("::").next().unwrap_or(&name);
            self.finding(
                c.span(),
                "unbounded-channel",
                format!("Unbounded channel `{fn_name}` can grow without backpressure"),
                vec!["channel constructed by an unbounded API".into()],
                0.91,
            );
        }
    }
    fn inspect_method(&mut self, c: &ExprMethodCall) {
        let m = c.method.to_string();
        if matches!(m.as_str(), "collect" | "buffer_unordered" | "buffered") {
            let s = c.span();
            if m == "collect" {
                self.finding(
                    s,
                    "unbounded-collection",
                    "Stream collection may accumulate the entire upstream before returning".into(),
                    vec!["collect() materializes all stream items".into()],
                    0.78,
                );
            } else if c
                .args
                .first()
                .is_none_or(|arg| !matches!(arg, Expr::Lit(_)))
            {
                self.finding(
                    s,
                    "unbounded-buffer",
                    format!("{m} has no statically visible concurrency bound"),
                    vec![format!("{m}() without a literal bound")],
                    0.72,
                );
            }
        }
    }
}
impl<'ast> Visit<'ast> for Analyzer<'_> {
    fn visit_expr_call(&mut self, n: &'ast ExprCall) {
        self.inspect_call(n);
        syn::visit::visit_expr_call(self, n)
    }
    fn visit_expr_method_call(&mut self, n: &'ast ExprMethodCall) {
        self.inspect_method(n);
        syn::visit::visit_expr_method_call(self, n)
    }
}
pub fn analyze_source(path: &str, source: &str, _config: &Config) -> Result<Vec<Finding>, String> {
    let file = syn::parse_file(source).map_err(|e| e.to_string())?;
    let mut a = Analyzer {
        path,
        findings: vec![],
    };
    a.visit_file(&file);
    Ok(a.findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_unbounded_and_collect() {
        let s="async fn f(){ let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<u8>(); let all = stream.collect::<Vec<_>>().await; }";
        let f = analyze_source("x.rs", s, &Config::default()).unwrap();
        let channel = f.iter().find(|x| x.kind == "unbounded-channel").unwrap();
        assert_eq!((channel.line, channel.column), (1, 30));
        assert!(f.iter().any(|x| x.kind == "unbounded-collection"));
    }
    #[test]
    fn rejects_malformed() {
        assert!(analyze_source("x.rs", "async fn {", &Config::default()).is_err());
    }
}
