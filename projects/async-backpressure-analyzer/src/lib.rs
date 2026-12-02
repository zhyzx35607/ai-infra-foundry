use proc_macro2::LineColumn;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use syn::{spanned::Spanned, visit::Visit, Expr, ExprCall, ExprMethodCall, ItemFn, Local, Pat};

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
pub struct Config { pub default_capacity: usize }
impl Default for Config { fn default() -> Self { Self { default_capacity: 64 } } }

#[derive(Clone)] struct Buffer { name: String, bounded: bool, line: usize, kind: String }
struct Analyzer<'a> { path: &'a str, findings: Vec<Finding>, buffers: HashMap<String, Buffer>, detached: HashSet<String> }
fn ident(p: &Pat) -> Option<String> { if let Pat::Ident(i)=p {Some(i.ident.to_string())} else {None} }
fn line(span: proc_macro2::Span) -> LineColumn { span.start() }
fn terminal_path(e: &Expr) -> Option<String> { match e { Expr::Path(p)=>p.path.segments.last().map(|s|s.ident.to_string()), Expr::Reference(r)=>terminal_path(&r.expr), _=>None } }
fn call_name(c: &ExprCall)->Option<String>{ if let Expr::Path(p)=&*c.func {Some(p.path.segments.iter().map(|s|s.ident.to_string()).collect::<Vec<_>>().join("::"))} else {None} }
impl<'a> Analyzer<'a> {
 fn finding(&mut self, span: proc_macro2::Span, kind:&str, message:String, evidence:Vec<String>, confidence:f32) {let s=span.start();let e=span.end(); self.findings.push(Finding{path:self.path.into(),line:s.line,column:s.column+1,end_line:e.line,end_column:e.column+1,severity:"warning".into(),confidence,kind:kind.into(),message,evidence});}
 fn inspect_call(&mut self,c:&ExprCall){let Some(name)=call_name(c) else{return}; let l=line(c.span()).line;
  if name.ends_with("::unbounded") || name.ends_with("::unbounded_channel") || name=="unbounded" { let v=c.args.iter().filter_map(terminal_path).next().unwrap_or_else(||format!("channel@{l}")); self.buffers.insert(v.clone(),Buffer{name:v,bounded:false,line:l,kind:"unbounded-channel".into()}); }
  if name.ends_with("::channel") || name=="channel" { let cap=c.args.first().and_then(|a|if let Expr::Lit(x)=a {if let syn::Lit::Int(i)=&x.lit{i.base10_parse::<usize>().ok()}else{None}}else{None}); let v=c.args.iter().skip(1).filter_map(terminal_path).next().unwrap_or_else(||format!("channel@{l}")); self.buffers.insert(v.clone(),Buffer{name:v,bounded:cap.is_some(),line:l,kind:"bounded-channel".into()}); }
  if name.ends_with("::spawn") || name=="spawn" { if let Some(arg)=c.args.first().and_then(terminal_path) {self.detached.insert(arg);} }
 }
 fn inspect_method(&mut self,c:&ExprMethodCall){let m=c.method.to_string(); if matches!(m.as_str(),"collect"|"buffer_unordered"|"buffered") {let p= c.args.iter().find_map(terminal_path).or_else(||terminal_path(&c.receiver)); let s=c.span(); if m=="collect" {self.finding(s,"unbounded-collection", "Stream collection may accumulate the entire upstream before returning".into(),vec!["collect() materializes all stream items".into()],0.78);} else if let Some(n)=c.args.first().and_then(|a|if let Expr::Lit(l)=a {if let syn::Lit::Int(i)=&l.lit{i.base10_parse::<usize>().ok()}else{None}}else{None}) {let _=n; } else {self.finding(s,"unbounded-buffer",format!("{m} has no statically visible concurrency bound"),vec![format!("{m}() without a literal bound")],0.72);} let _=p;}}
}
impl<'ast> Visit<'ast> for Analyzer<'_> {
 fn visit_expr_call(&mut self,n:&'ast ExprCall){self.inspect_call(n); syn::visit::visit_expr_call(self,n)}
 fn visit_expr_method_call(&mut self,n:&'ast ExprMethodCall){self.inspect_method(n);syn::visit::visit_expr_method_call(self,n)}
 fn visit_item_fn(&mut self,n:&'ast ItemFn){self.buffers.clear();self.detached.clear();syn::visit::visit_item_fn(self,n);}
 fn visit_local(&mut self,n:&'ast Local){ if let (Some(name),Some(init))=(ident(&n.pat),n.init.as_ref()){ if let Expr::Call(c)=&*init.expr {if let Some(api)=call_name(c){if api.ends_with("::unbounded")||api.ends_with("::unbounded_channel")||api.ends_with("::channel"){let l=line(c.span()).line;let bounded=api.ends_with("::channel") && !api.ends_with("::unbounded_channel");self.buffers.insert(name.clone(),Buffer{name,bounded,line:l,kind:if bounded{"bounded-channel"}else{"unbounded-channel"}.into()});}}} } syn::visit::visit_local(self,n); }
}
pub fn analyze_source(path:&str,source:&str,_config:&Config)->Result<Vec<Finding>,String>{let file=syn::parse_file(source).map_err(|e|e.to_string())?;let mut a=Analyzer{path,findings:vec![],buffers:HashMap::new(),detached:HashSet::new()};a.visit_file(&file);let risky:Vec<Buffer>=a.buffers.values().filter(|b|!b.bounded).cloned().collect();for b in risky {let span=proc_macro2::Span::call_site();let kind=b.kind.clone();a.finding(span,"unbounded-channel",format!("Unbounded channel `{}` can grow without backpressure",b.name),vec![format!("channel created at line {} ({kind})",b.line),"no capacity limit is encoded by this channel API".into()],0.91);} Ok(a.findings)}

#[cfg(test)] mod tests {use super::*;#[test]fn finds_unbounded_and_collect(){let s="async fn f(){ let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<u8>(); let all = stream.collect::<Vec<_>>().await; }";let f=analyze_source("x.rs",s,&Config::default()).unwrap();assert!(f.iter().any(|x|x.kind=="unbounded-channel"));assert!(f.iter().any(|x|x.kind=="unbounded-collection"));}#[test]fn rejects_malformed(){assert!(analyze_source("x.rs","async fn {",&Config::default()).is_err());}}
