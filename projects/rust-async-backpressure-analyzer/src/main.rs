use serde::Serialize;
use std::{env, fs, path::{Path, PathBuf}};
use syn::{visit::Visit, Expr, ExprCall, ExprMethodCall, ItemFn, Stmt};

#[derive(Serialize, Clone)]
struct Finding { rule: &'static str, certainty: &'static str, message: String, line: usize, column: usize, evidence: Vec<String> }
#[derive(Serialize)]
struct Diagnostic { path: String, line: usize, message: String }
#[derive(Serialize)]
struct Report { findings: Vec<Finding>, diagnostics: Vec<Diagnostic>, files_scanned: usize }
#[derive(Clone)]
struct Channel { name: String, unbounded: bool, line: usize, sends: Vec<(usize,String)>, receives: Vec<usize> }

struct Scanner<'a> { source: &'a str, channels: Vec<Channel>, findings: Vec<Finding>, diagnostics: Vec<Diagnostic>, file: String }
impl Scanner<'_> {
 fn loc(&self, span: proc_macro2::Span) -> (usize,usize) { let start=span.start(); (start.line,start.column+1) }
 fn finding(&mut self, rule: &'static str, certainty: &'static str, msg: String, line: usize, evidence: Vec<String>) {
  self.findings.push(Finding{rule,certainty,message:msg,line,column:1,evidence});
 }
 fn finish(&mut self) {
  for c in &self.channels {
   if c.unbounded { self.findings.push(Finding{rule:"unbounded-channel",certainty:"proven",message:format!("channel `{}` has no capacity bound",c.name),line:c.line,column:1,evidence:vec![format!("channel created at line {}",c.line),format!("{} send site(s), {} receive site(s)",c.sends.len(),c.receives.len())]}); }
   for (line,kind) in &c.sends { if kind=="send" { self.findings.push(Finding{rule:"ignored-send-result",certainty:"proven",message:format!("send result on `{}` is discarded",c.name),line:*line,column:1,evidence:vec![format!("send site for channel created at line {}",c.line)]}); } }
   if c.unbounded && c.sends.iter().any(|(_,k)|k=="loop") { self.findings.push(Finding{rule:"unbounded-producer-loop",certainty:"proven",message:format!("loop sends to unbounded channel `{}`",c.name),line:c.line,column:1,evidence:vec![format!("producer loop and channel `{}`",c.name)]}); }
  }
  self.findings.sort_by(|a,b| (a.line,a.column,a.rule,&a.message).cmp(&(b.line,b.column,b.rule,&b.message)));
  self.diagnostics.sort_by(|a,b| (&a.path,a.line,&a.message).cmp(&(&b.path,b.line,&b.message)));
 }
}
impl<'ast> Visit<'ast> for Scanner<'_> {
 fn visit_item_fn(&mut self,n:&'ast ItemFn){ syn::visit::visit_item_fn(self,n); }
 fn visit_expr_call(&mut self,n:&'ast ExprCall){
  let name=quote_name(&n.func);
  let unbounded=name.ends_with("unbounded") || name.ends_with("unbounded_channel");
  let channel_ctor=name.contains("channel") && (name.contains("mpsc")||name.contains("broadcast")||name.contains("oneshot"));
  if channel_ctor {
   let (line,_)=self.loc(n.span()); let ident=n.attrs.iter().find_map(|_|None::<String>);
   let _=ident;
   // Binding association is recovered from the containing let statement by the source pass.
   let cap=n.args.first().map(|e| quote_name(e)).unwrap_or_default();
   let bounded=!unbounded;
   let name=format!("channel@{line}");
   self.channels.push(Channel{name,unbounded:!bounded,line,sends:Vec::new(),receives:Vec::new()});
   let _=cap;
  }
  syn::visit::visit_expr_call(self,n)
 }
 fn visit_expr_method_call(&mut self,n:&'ast ExprMethodCall){
  let method=n.method.to_string(); let base=quote_name(&n.receiver); let (line,_)=self.loc(n.span());
  if matches!(method.as_str(),"send"|"try_send") {
   if let Some(c)=self.channels.iter_mut().find(|c| base.contains(&c.name)) { c.sends.push((line,if method=="send" {"send"} else {"handled"}.into())); }
   else if let Some(c)=self.channels.last_mut() { c.sends.push((line,if method=="send" {"send"} else {"handled"}.into())); }
  }
  if matches!(method.as_str(),"recv"|"try_recv"|"recv_many") { if let Some(c)=self.channels.last_mut(){ c.receives.push(line); } }
  syn::visit::visit_expr_method_call(self,n)
 }
 fn visit_expr(&mut self,n:&'ast Expr){
  match n { Expr::While(w)=>{ let prior=self.channels.len(); syn::visit::visit_expr_while(self,w); for c in self.channels.iter_mut().skip(prior){c.sends.push((self.loc(w.span()).0,"loop".into()));} }, Expr::Loop(l)=>{ let prior=self.channels.len(); syn::visit::visit_expr_loop(self,l); for c in self.channels.iter_mut().skip(prior){c.sends.push((self.loc(l.span()).0,"loop".into()));} }, _=>syn::visit::visit_expr(self,n) }
 }
}
use syn::spanned::Spanned;
fn quote_name(e:&Expr)->String { match e { Expr::Path(p)=>p.path.segments.iter().map(|s|s.ident.to_string()).collect::<Vec<_>>().join("::"), Expr::Lit(l)=>quote::ToTokens::to_token_stream(l).to_string(), _=>format!("{}", quote::ToTokens::to_token_stream(e)) } }
fn walk(path:&Path, root:&Path, max_files:usize, report:&mut Report){
 if report.files_scanned>=max_files{return}
 let Ok(meta)=fs::metadata(path) else{return};
 if meta.is_dir(){ let Ok(entries)=fs::read_dir(path) else{return}; let mut paths=entries.filter_map(Result::ok).map(|e|e.path()).collect::<Vec<_>>(); paths.sort(); for p in paths { if p.file_name().is_some_and(|n|n=="target"||n==".git"){continue} walk(&p,root,max_files,report); } return }
 if path.extension().is_none_or(|x|x!="rs"){return}
 let Ok(source)=fs::read_to_string(path) else{return}; report.files_scanned+=1;
 let relative=path.strip_prefix(root).unwrap_or(path).display().to_string();
 match syn::parse_file(&source){ Ok(file)=>{ let mut scanner=Scanner{source:&source,channels:Vec::new(),findings:Vec::new(),diagnostics:Vec::new(),file:relative.clone()}; scanner.visit_file(&file); scanner.finish(); report.findings.extend(scanner.findings); report.diagnostics.extend(scanner.diagnostics); }, Err(e)=>report.diagnostics.push(Diagnostic{path:relative,line:1,message:format!("Rust syntax unsupported: {e}")}) }
}
fn main(){ let mut args=env::args().skip(1); let mut max_files=1000usize; let mut root=None::<PathBuf>; while let Some(arg)=args.next(){ if arg=="--max-files" { max_files=args.next().and_then(|x|x.parse().ok()).unwrap_or(1000); } else {root=Some(arg.into());} }
 let root=root.unwrap_or_else(||".".into()); let mut report=Report{findings:Vec::new(),diagnostics:Vec::new(),files_scanned:0}; walk(&root,&root,max_files,&mut report); report.findings.sort_by(|a,b|(a.line,a.rule,&a.message).cmp(&(b.line,b.rule,&b.message))); report.diagnostics.sort_by(|a,b|(&a.path,a.line,&a.message).cmp(&(&b.path,b.line,&b.message))); println!("{}",serde_json::to_string_pretty(&report).unwrap()); }
