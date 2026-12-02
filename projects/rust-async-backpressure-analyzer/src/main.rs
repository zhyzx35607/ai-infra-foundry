use serde::Serialize;
use std::{collections::BTreeSet, env, fs, path::{Path, PathBuf}};
use syn::{spanned::Spanned, visit::Visit, Expr, ExprCall, ExprMethodCall, File, ItemFn, Pat};
use quote::ToTokens;

#[derive(Serialize, Clone)]
struct Finding { path: String, rule: &'static str, certainty: &'static str, message: String, line: usize, column: usize, evidence: Vec<String> }
#[derive(Serialize, Clone)]
struct Diagnostic { path: String, line: usize, message: String }
#[derive(Serialize)]
struct Report { findings: Vec<Finding>, diagnostics: Vec<Diagnostic>, files_scanned: usize }
#[derive(Clone)]
struct Channel { id: usize, label: String, unbounded: bool, line: usize, senders: BTreeSet<String>, receivers: BTreeSet<String>, sends: Vec<(usize, String, bool)>, receives: Vec<usize> }

struct Analyzer { path: String, findings: Vec<Finding>, diagnostics: Vec<Diagnostic>, channels: Vec<Channel>, next_id: usize }
impl Analyzer {
    fn loc(span: proc_macro2::Span) -> (usize, usize) { let p = span.start(); (p.line, p.column + 1) }
    fn diagnostic(&mut self, span: proc_macro2::Span, message: impl Into<String>) {
        let (line, _) = Self::loc(span);
        self.diagnostics.push(Diagnostic { path: self.path.clone(), line, message: message.into() });
    }
    fn finish(&mut self) {
        let channels = self.channels.clone();
        for c in &channels {
            if c.unbounded { self.findings.push(Finding{path:self.path.clone(),rule:"unbounded-channel",certainty:"proven",message:format!("channel `{}` has no capacity bound",c.label),line:c.line,column:1,evidence:vec![format!("constructor at line {}",c.line),format!("{} sender handle(s), {} receiver handle(s), {} send site(s), {} receive site(s)",c.senders.len(),c.receivers.len(),c.sends.len(),c.receives.len())]}); if c.sends.iter().any(|(_,_,l)|*l) { self.findings.push(Finding{path:self.path.clone(),rule:"unbounded-producer-loop",certainty:"evidence",message:format!("unbounded channel `{}` has a send in a loop",c.label),line:c.line,column:1,evidence:vec!["tracked send site is inside repeated flow".into()]}); } }
            for (line,kind,checked) in &c.sends { if kind=="send" && !checked { self.findings.push(Finding{path:self.path.clone(),rule:"ignored-send-result",certainty:"evidence",message:format!("send result on `{}` is not visibly handled",c.label),line:*line,column:1,evidence:vec![format!("tracked sender handle; channel created at line {}",c.line)]}); } }
        }
    }
}
struct FlowVisitor<'a>{analyzer:&'a mut Analyzer,loop_depth:usize}
impl<'ast> Visit<'ast> for FlowVisitor<'_>{
    fn visit_local(&mut self,n:&'ast syn::Local){if let Some(init)=&n.init{if let Expr::Call(call)=&*init.expr{let name=expr_name(&call.func);let low=name.to_ascii_lowercase();if low.contains("channel")&&["mpsc","broadcast","oneshot","flume","async_channel"].iter().any(|s|low.contains(s)){let id=self.analyzer.next_id;self.analyzer.next_id+=1;let(line,_)=Analyzer::loc(call.span());let unbounded=low.contains("unbounded");self.analyzer.channels.push(Channel{id,label:format!("channel@{line}"),unbounded,line,senders:BTreeSet::new(),receivers:BTreeSet::new(),sends:vec![],receives:vec![]});if let Pat::Tuple(t)=&n.pat{for(i,p)in t.elems.iter().enumerate(){if let Pat::Ident(x)=p{if i==0{self.analyzer.channels.last_mut().unwrap().senders.insert(x.ident.to_string());}else{self.analyzer.channels.last_mut().unwrap().receivers.insert(x.ident.to_string());}}}}}}else if let Pat::Ident(p)=&n.pat{let name=expr_name(&init.expr);if name.ends_with(".clone()"){let base=name.trim_end_matches(".clone()");for c in &mut self.analyzer.channels{if c.senders.contains(base){c.senders.insert(p.ident.to_string());}
                if c.receivers.contains(base){c.receivers.insert(p.ident.to_string());}}}}}syn::visit::visit_local(self,n)}
    fn visit_item_fn(&mut self,n:&'ast ItemFn){let start=self.analyzer.channels.len();syn::visit::visit_item_fn(self,n);for c in self.analyzer.channels.iter_mut().skip(start){c.id=start;}}
    fn visit_expr_while(&mut self,n:&'ast syn::ExprWhile){self.loop_depth+=1;syn::visit::visit_expr_while(self,n);self.loop_depth-=1;}
    fn visit_expr_for_loop(&mut self,n:&'ast syn::ExprForLoop){self.loop_depth+=1;syn::visit::visit_expr_for_loop(self,n);self.loop_depth-=1;}
    fn visit_expr_call(&mut self,n:&'ast ExprCall){let name=expr_name(&n.func);if name.ends_with("spawn")||name.ends_with("spawn_local"){self.analyzer.diagnostic(n.span(),"spawned task capture and completion flow are unsupported")}syn::visit::visit_expr_call(self,n)}
    fn visit_expr_method_call(&mut self,n:&'ast ExprMethodCall){let name=n.method.to_string();let receiver=n.receiver.to_token_stream().to_string();let(line,_)=Analyzer::loc(n.span());let matching=|c:&&mut Channel| c.senders.iter().any(|s|receiver==*s||receiver.starts_with(&format!("{s}.")));if matches!(name.as_str(),"send"|"try_send"|"blocking_send"){if let Some(c)=self.analyzer.channels.iter_mut().find(matching){c.sends.push((line,name.clone(),name!="send"||self.loop_depth>0));}}
        if matches!(name.as_str(),"recv"|"try_recv"|"recv_many"){if let Some(c)=self.analyzer.channels.iter_mut().find(|c|c.receivers.iter().any(|s|receiver==*s||receiver.starts_with(&format!("{s}.")))){c.receives.push(line);}}syn::visit::visit_expr_method_call(self,n)}
    fn visit_expr_loop(&mut self,n:&'ast syn::ExprLoop){self.analyzer.diagnostic(n.span(),"loop contains queue/task activity; repeated-flow analysis is conservative");self.loop_depth+=1;syn::visit::visit_expr_loop(self,n);self.loop_depth-=1;}
    fn visit_expr_await(&mut self,n:&'ast syn::ExprAwait){self.visit_expr(&n.base)}
    fn visit_stmt_macro(&mut self,n:&'ast syn::StmtMacro){self.analyzer.diagnostic(n.span(),"macro body is opaque; queue/task flow is not analyzed")}
    fn visit_expr_macro(&mut self,n:&'ast syn::ExprMacro){self.analyzer.diagnostic(n.span(),"macro body is opaque; queue/task flow is not analyzed")}
}
fn expr_name(e:&Expr)->String { match e { Expr::Path(p)=>p.path.segments.iter().map(|s|s.ident.to_string()).collect::<Vec<_>>().join("::"), Expr::Field(f)=>format!("{}.{}",expr_name(&f.base),f.member.to_token_stream()), Expr::Reference(r)=>expr_name(&r.expr), Expr::Paren(p)=>expr_name(&p.expr), _=>e.to_token_stream().to_string() } }

fn analyze(path:&Path, root:&Path, report:&mut Report, max_files:usize) {
    if report.files_scanned>=max_files{return}
    let relative=if path==root {path.file_name().unwrap_or_default().to_string_lossy().into_owned()} else {path.strip_prefix(root).unwrap_or(path).display().to_string()};
    let meta=match fs::metadata(path){Ok(m)=>m,Err(e)=>{report.diagnostics.push(Diagnostic{path:relative,line:1,message:format!("cannot read path: {e}")});return}};
    if meta.is_dir(){let mut entries=match fs::read_dir(path){Ok(r)=>r.filter_map(Result::ok).map(|e|e.path()).collect::<Vec<_>>(),Err(e)=>{report.diagnostics.push(Diagnostic{path:relative,line:1,message:format!("cannot scan directory: {e}")});return}};entries.sort();for p in entries{if p.file_name().is_some_and(|n|n=="target"||n==".git"){continue}analyze(&p,root,report,max_files);}return}
    if path.extension().is_none_or(|x|x!="rs"){return}
    let source=match fs::read_to_string(path){Ok(s)=>s,Err(e)=>{report.diagnostics.push(Diagnostic{path:relative,line:1,message:format!("cannot read Rust source: {e}")});return}};
    report.files_scanned+=1;
    match syn::parse_file(&source){Ok(file)=>{let mut a=Analyzer{path:relative,findings:vec![],diagnostics:vec![],channels:vec![],next_id:0}; a.scan_file(&file); a.finish(); report.findings.extend(a.findings);report.diagnostics.extend(a.diagnostics);},Err(e)=>report.diagnostics.push(Diagnostic{path:relative,line:1,message:format!("Rust syntax unsupported: {e}")})}
}
impl Analyzer { fn scan_file(&mut self,file:&File){let mut visitor=FlowVisitor{analyzer:self,loop_depth:0};visitor.visit_file(file);} }
fn main(){let mut args=env::args().skip(1);let mut max_files=1000usize;let mut root=None::<PathBuf>;while let Some(arg)=args.next(){if arg=="--max-files"{max_files=args.next().and_then(|x|x.parse().ok()).unwrap_or(1000);}else if arg=="--help"||arg=="-h"{println!("Usage: rust-async-backpressure-analyzer [--max-files N] <path>\nScans Rust source and emits JSON findings with evidence and unsupported-pattern diagnostics.");return}else{root=Some(arg.into());}}let root=root.unwrap_or_else(||".".into());let mut report=Report{findings:vec![],diagnostics:vec![],files_scanned:0};analyze(&root,&root,&mut report,max_files);report.findings.sort_by(|a,b|(&a.path,a.line,a.column,a.rule,&a.message).cmp(&(&b.path,b.line,b.column,b.rule,&b.message)));report.diagnostics.sort_by(|a,b|(&a.path,a.line,&a.message).cmp(&(&b.path,b.line,&b.message)));println!("{}",serde_json::to_string_pretty(&report).unwrap());}
