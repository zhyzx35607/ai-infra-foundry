use serde_json::Value;
use std::{fmt, io::{Read, Cursor}};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic { pub code: &'static str, pub message: String, pub offset: usize }
impl fmt::Display for Diagnostic { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{} at byte {}: {}", self.code, self.offset, self.message) } }
impl std::error::Error for Diagnostic {}
fn err(code: &'static str, message: impl Into<String>, offset: usize) -> Diagnostic { Diagnostic { code, message: message.into(), offset } }

#[derive(Debug, Clone, Copy)] pub enum Compare { Eq, Ne, Gt, Ge, Lt, Le }
#[derive(Debug, Clone)] pub enum Selector { Child(String), Index(usize), Wildcard, RecursiveChild(String), RecursiveWildcard, Filter(String, Compare, Value) }
#[derive(Debug, Clone, Default)] pub struct Ast { pub selectors: Vec<Selector> }
#[derive(Debug, Clone)] pub struct Limits { pub max_depth: usize, pub max_matches: usize, pub max_input_bytes: usize }
impl Default for Limits { fn default() -> Self { Self { max_depth: 256, max_matches: 100_000, max_input_bytes: 64 * 1024 * 1024 } } }

pub fn parse(s: &str) -> Result<Ast, Diagnostic> {
    let b=s.as_bytes(); if b.first()!=Some(&b'$') { return Err(err("SYNTAX","expression must start with '$'",0)); }
    let mut i=1; let mut a=Ast::default();
    while i<b.len() {
        if b[i]==b'.' { i+=1; let recursive=if b.get(i)==Some(&b'.'){i+=1;true}else{false};
            if b.get(i)==Some(&b'*') { i+=1; a.selectors.push(if recursive{Selector::RecursiveWildcard}else{Selector::Wildcard}); }
            else { let st=i; while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric()||*c==b'_'||*c==b'-'){i+=1;} if i==st{return Err(err("SYNTAX","expected property after dot",i));} let k=s[st..i].to_owned(); a.selectors.push(if recursive{Selector::RecursiveChild(k)}else{Selector::Child(k)}); }
        } else if b[i]==b'[' { let st=i; i+=1; match b.get(i) {
            Some(b'*')=>{i+=1;if b.get(i)!=Some(&b']'){return Err(err("SYNTAX","expected closing bracket",i));}i+=1;a.selectors.push(Selector::Wildcard);},
            Some(q @ (b'\''|b'"'))=>{let q=*q;i+=1;let ks=i;while i<b.len()&&b[i]!=q {if b[i]==b'\\'{return Err(err("UNSUPPORTED","escaped property names are not supported",i));}i+=1;}if i==b.len(){return Err(err("SYNTAX","unterminated property",st));}let k=s[ks..i].to_owned();i+=1;if b.get(i)!=Some(&b']'){return Err(err("SYNTAX","expected closing bracket",i));}i+=1;a.selectors.push(Selector::Child(k));},
            Some(b'?') if b.get(i+1)==Some(&b'(')=>{i+=2;let fs=i;while i<b.len()&&b[i]!=b')'{i+=1;}if i==b.len(){return Err(err("SYNTAX","unterminated filter",st));}let sel=parse_filter(s[fs..i].trim(),fs)?;i+=1;if b.get(i)!=Some(&b']'){return Err(err("SYNTAX","expected closing bracket",i));}i+=1;a.selectors.push(sel);},
            Some(c) if c.is_ascii_digit()=>{let ns=i;while b.get(i).is_some_and(u8::is_ascii_digit){i+=1;}let n=s[ns..i].parse().map_err(|_|err("SYNTAX","invalid index",ns))?;if b.get(i)!=Some(&b']'){return Err(err("SYNTAX","expected closing bracket",i));}i+=1;a.selectors.push(Selector::Index(n));},
            _=>return Err(err("UNSUPPORTED","unsupported bracket expression",st)),
        }} else {return Err(err("UNSUPPORTED","unsupported JSONPath expression",i));}
    } Ok(a)
}
fn parse_filter(s:&str,off:usize)->Result<Selector,Diagnostic>{let s=s.strip_prefix("@.").ok_or_else(||err("UNSUPPORTED","filter must use a direct property",off))?;for (sym,op) in [(">=",Compare::Ge),("<=",Compare::Le),("==",Compare::Eq),("!=",Compare::Ne),(">",Compare::Gt),("<",Compare::Lt)] {if let Some(p)=s.find(sym){let key=s[..p].trim();if key.is_empty()||!key.bytes().all(|c|c.is_ascii_alphanumeric()||c==b'_'||c==b'-'){return Err(err("UNSUPPORTED","filter property must be a simple name",off));}let v:Value=serde_json::from_str(s[p+sym.len()..].trim()).map_err(|_|err("UNSUPPORTED","filter expects a JSON scalar",off+p+sym.len()))?;if v.is_array()||v.is_object(){return Err(err("UNSUPPORTED","filter expects a JSON scalar",off));}return Ok(Selector::Filter(key.into(),op,v));}}Err(err("UNSUPPORTED","unsupported filter expression",off))}

/// Evaluates one JSON document through serde_json's streaming token deserializer. Matched subtrees alone are materialized.
pub fn evaluate<R: Read>(reader:R, ast:&Ast, limits:&Limits)->Result<Vec<Match>,Diagnostic>{let d=serde_json::Deserializer::from_reader(reader);let mut stream=d.into_iter::<Value>();let root=stream.next().ok_or_else(||err("JSON","empty input",0))?.map_err(|e|err("JSON",e.to_string(),e.column()))?;if stream.byte_offset()>limits.max_input_bytes{return Err(err("INPUT_LIMIT","input exceeds configured byte limit",limits.max_input_bytes));}let mut values=vec![(root,0usize)];for sel in &ast.selectors{let mut next=Vec::new();for (v,depth) in values{if depth>limits.max_depth{return Err(err("DEPTH_LIMIT","document depth exceeds configured limit",0));}apply(v,depth,sel,&mut next,limits)?;}values=next;}Ok(values.into_iter().map(|(value,_)|Match{value}).collect())}
#[derive(Debug)] pub struct Match { pub value: Value }
fn apply(v:Value,d:usize,s:&Selector,out:&mut Vec<(Value,usize)>,l:&Limits)->Result<(),Diagnostic>{let mut push=|v,depth|{if out.len()>=l.max_matches{return Err(err("MATCH_LIMIT","match count exceeds configured limit",0));}out.push((v,depth));Ok(())};match s {Selector::Child(k)=>if let Some(x)=v.get(k){push(x.clone(),d+1)?},Selector::Index(i)=>if let Some(x)=v.get(*i){push(x.clone(),d+1)?},Selector::Wildcard=>match v{Value::Array(a)=>for x in a{push(x,d+1)?},Value::Object(o)=>for (_,x) in o{push(x,d+1)?},_=>{}},Selector::Filter(k,op,e)=>if let Value::Array(a)=v{for x in a{if x.get(k).is_some_and(|y|compare(y,*op,e)){push(x,d+1)?}}},Selector::RecursiveChild(_)|Selector::RecursiveWildcard=>{let key=if let Selector::RecursiveChild(k)=s{Some(k.as_str())}else{None};recursive(v,d,key,out,l)?}}Ok(())}
fn recursive(v:Value,d:usize,key:Option<&str>,out:&mut Vec<(Value,usize)>,l:&Limits)->Result<(),Diagnostic>{if d>l.max_depth{return Err(err("DEPTH_LIMIT","document depth exceeds configured limit",0));}match v{Value::Array(a)=>for x in a{if key.is_none(){if out.len()>=l.max_matches{return Err(err("MATCH_LIMIT","match count exceeds configured limit",0));}out.push((x.clone(),d+1));}recursive(x,d+1,key,out,l)?},Value::Object(o)=>for(k,x)in o{if key.is_none_or(|wanted|wanted==k){if out.len()>=l.max_matches{return Err(err("MATCH_LIMIT","match count exceeds configured limit",0));}out.push((x.clone(),d+1));}recursive(x,d+1,key,out,l)?},_=>{}}Ok(())}
fn compare(a:&Value,op:Compare,b:&Value)->bool{let ord=match(a,b){(Value::Number(x),Value::Number(y))=>x.as_f64().zip(y.as_f64()).and_then(|(x,y)|x.partial_cmp(&y)),(Value::String(x),Value::String(y))=>Some(x.cmp(y)),_=>None};if let Some(o)=ord{return match op{Compare::Eq=>o.is_eq(),Compare::Ne=>!o.is_eq(),Compare::Gt=>o.is_gt(),Compare::Ge=>!o.is_lt(),Compare::Lt=>o.is_lt(),Compare::Le=>!o.is_gt()};}match op{Compare::Eq=>a==b,Compare::Ne=>a!=b,_=>false}}

pub fn evaluate_text(input:&str,ast:&Ast,limits:&Limits)->Result<Vec<Match>,Diagnostic>{if input.len()>limits.max_input_bytes{return Err(err("INPUT_LIMIT","input exceeds configured byte limit",limits.max_input_bytes));}evaluate(Cursor::new(input.as_bytes()),ast,limits)}
pub fn materializing_reference(input:&str,ast:&Ast,limits:&Limits)->Result<Vec<Value>,Diagnostic>{let root:Value=serde_json::from_str(input).map_err(|e|err("JSON",e.to_string(),e.column()))?;let mut vals=vec![(root,0usize)];for s in &ast.selectors{let mut n=Vec::new();for (v,d) in vals{apply(v,d,s,&mut n,limits)?;}vals=n;}Ok(vals.into_iter().map(|(v,_)|v).collect())}

#[cfg(test)] mod tests { use super::*; #[test] fn selectors_filters_and_recursive_find_values(){let text=r#"{"root":{"items":[{"n":1},{"n":7}]},"other":{"items":[]}}"#;let ast=parse("$.root.items[?(@.n >= 7)].n").unwrap();assert_eq!(evaluate_text(text,&ast,&Limits::default()).unwrap()[0].value,7);let ast=parse("$..items").unwrap();assert_eq!(evaluate_text(text,&ast,&Limits::default()).unwrap().len(),2);}
#[test] fn reports_syntax_and_bounded_failures(){assert_eq!(parse("$.x[1:3]").unwrap_err().code,"UNSUPPORTED");let ast=parse("$.x[*]").unwrap();let limits=Limits{max_matches:1,..Limits::default()};assert_eq!(evaluate_text(r#"{"x":[1,2]}"#,&ast,&limits).unwrap_err().code,"MATCH_LIMIT");let limits=Limits{max_input_bytes:3,..Limits::default()};assert_eq!(evaluate_text("{\"x\":1}",&parse("$").unwrap(),&limits).unwrap_err().code,"INPUT_LIMIT");assert_eq!(evaluate_text("{bad",&parse("$").unwrap(),&Limits::default()).unwrap_err().code,"JSON");}}
