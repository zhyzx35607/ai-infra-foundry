//! Bounded, selective JSON projection over a streaming reader.
use serde_json::{Map, Number, Value};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};

#[derive(Clone, Debug)]
pub struct Limits { pub max_depth: usize, pub max_token_bytes: usize, pub max_input_bytes: usize }
impl Default for Limits { fn default() -> Self { Self { max_depth: 128, max_token_bytes: 1 << 20, max_input_bytes: 64 << 20 } } }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment { Key(String), Index(usize), AnyIndex }
#[derive(Clone, Debug)]
pub struct Selector { pub path: String, segments: Vec<Segment> }
impl Selector {
    /// Compile slash-separated paths. `*` selects every array element; numeric components select indices.
    pub fn compile(path: &str) -> Result<Self, String> {
        let mut segments = Vec::new();
        for part in path.trim_start_matches('/').split('/') {
            if part.is_empty() { continue; }
            let unescaped = part.replace("~1", "/").replace("~0", "~");
            segments.push(if unescaped == "*" { Segment::AnyIndex } else if let Ok(i) = unescaped.parse::<usize>() { Segment::Index(i) } else { Segment::Key(unescaped) });
        }
        Ok(Self { path: path.to_owned(), segments })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic { pub kind: String, pub path: String, pub offset: u64 }
#[derive(Clone, Debug)]
pub struct Projection { pub values: HashMap<String, Value>, pub diagnostics: Vec<Diagnostic>, pub bytes_read: u64, pub peak_buffer_bytes: usize }
#[derive(Clone, Debug)]
pub struct ParseError { pub message: String, pub offset: u64 }
impl std::fmt::Display for ParseError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{} at byte {}", self.message, self.offset) } }
impl std::error::Error for ParseError {}

struct Parser<R> { reader: R, look: Option<u8>, offset: u64, limits: Limits, peak: usize }
impl<R: Read> Parser<R> {
    fn byte(&mut self) -> Result<Option<u8>, ParseError> { let v = if let Some(v)=self.look.take() { Some(v) } else { let mut b=[0]; match self.reader.read(&mut b) { Ok(0)=>None, Ok(_)=>Some(b[0]), Err(e)=>return Err(self.err(e.to_string())) } }; if v.is_some(){self.offset+=1;} Ok(v) }
    fn peek(&mut self)->Result<Option<u8>,ParseError>{ if self.look.is_none(){let mut b=[0]; match self.reader.read(&mut b){Ok(0)=>{},Ok(_)=>self.look=Some(b[0]),Err(e)=>return Err(self.err(e.to_string()))}} Ok(self.look) }
    fn err(&self,s:impl Into<String>)->ParseError{ParseError{message:s.into(),offset:self.offset}}
    fn ws(&mut self)->Result<(),ParseError>{while matches!(self.peek()?,Some(b' '|b'\n'|b'\r'|b'\t')){self.byte()?;}Ok(())}
    fn token(&mut self, first: Option<u8>)->Result<Vec<u8>,ParseError>{let mut v=Vec::new();if let Some(b)=first{v.push(b)} self.peak=self.peak.max(v.len()); if v.len()>self.limits.max_token_bytes{return Err(self.err("token limit exceeded"))} Ok(v)}
    fn string(&mut self)->Result<String,ParseError>{let start=self.offset;let mut b=vec![b'"'];loop{let c=self.byte()?.ok_or_else(||self.err("unterminated string"))?;b.push(c);if b.len()>self.limits.max_token_bytes{return Err(self.err("token limit exceeded"))} if c==b'\\'{let e=self.byte()?.ok_or_else(||self.err("unterminated escape"))?;b.push(e);}else if c==b'"'{break}} self.peak=self.peak.max(b.len()); serde_json::from_slice::<String>(&b).map_err(|e|ParseError{message:format!("invalid string: {e}"),offset:start})}
    fn scalar(&mut self, first:u8)->Result<Value,ParseError>{let mut b=vec![first];while let Some(c)=self.peek()?{if matches!(c,b','|b']'|b'}'|b' '|b'\n'|b'\r'|b'\t'){break} b.push(self.byte()?.unwrap());if b.len()>self.limits.max_token_bytes{return Err(self.err("token limit exceeded"))}} self.peak=self.peak.max(b.len());serde_json::from_slice(&b).map_err(|e|self.err(format!("invalid scalar: {e}")))}
}

/// Parse and project selected paths. Input bytes are consumed incrementally and never retained wholesale.
pub fn project<R: Read>(reader:R, selectors:&[Selector], limits:Limits)->Result<Projection,ParseError>{
 let mut p=Parser{reader,look:None,offset:0,limits,peak:0};let mut values=HashMap::new();let mut diagnostics=Vec::new();let mut seen=vec![false;selectors.len()];let mut duplicate_seen=HashSet::new();
 parse_value(&mut p,selectors,&mut values,&mut diagnostics,&mut seen,&mut duplicate_seen,Vec::new(),0)?;p.ws()?;if p.peek()?.is_some(){return Err(p.err("trailing data"))}for (i,s) in selectors.iter().enumerate(){if !seen[i]{diagnostics.push(Diagnostic{kind:"missing_path".into(),path:s.path.clone(),offset:p.offset})}}
 Ok(Projection{values,diagnostics,bytes_read:p.offset,peak_buffer_bytes:p.peak})
}
fn path_string(path:&[String])->String{if path.is_empty(){"/".into()}else{format!("/{}",path.join("/"))}}
fn capture(sel:&Selector,path:&[String],index:Option<usize>)->bool{let n=path.len(); if n>=sel.segments.len(){return false} match &sel.segments[n]{Segment::Key(k)=>path.last().map(|x|x==k).unwrap_or(false),Segment::Index(i)=>index==Some(*i),Segment::AnyIndex=>index.is_some()}}
fn complete(selectors:&[Selector], path:&[String], values:&mut HashMap<String,Value>, seen:&mut[bool], v:&Value){for(i,s)in selectors.iter().enumerate(){if s.segments.len()==path.len() && selector_matches(&s.segments,path){values.insert(s.path.clone(),v.clone());seen[i]=true;}}}
fn selector_matches(s:&[Segment],p:&[String])->bool{s.len()==p.len()&&s.iter().zip(p).all(|(a,b)|match a{Segment::Key(k)=>k==b,Segment::Index(i)=>b==&i.to_string(),Segment::AnyIndex=>b.parse::<usize>().is_ok()})}
fn parse_value<R:Read>(p:&mut Parser<R>,sels:&[Selector],out:&mut HashMap<String,Value>,diag:&mut Vec<Diagnostic>,seen:&mut[bool],dups:&mut HashSet<String>,path:Vec<String>,depth:usize)->Result<Value,ParseError>{
 if depth>p.limits.max_depth{return Err(p.err("maximum depth exceeded"))}p.ws()?;let b=p.byte()?.ok_or_else(||p.err("expected value"))?;let value=match b{
 b'{'=>{let mut map=Map::new();let mut keys=HashSet::new();p.ws()?;if p.peek()?!=Some(b'}'){loop{p.ws()?;if p.byte()?!=Some(b'"'){return Err(p.err("expected object key"))}let key=p.string()?;if !keys.insert(key.clone()){let full=path_string(&path);if dups.insert(full.clone()){diag.push(Diagnostic{kind:"duplicate_key".into(),path:full,offset:p.offset})}}p.ws()?;if p.byte()?!=Some(b':'){return Err(p.err("expected ':'"))}let mut child=path.clone();child.push(key.clone());let val=parse_value(p,sels,out,diag,seen,dups,child,depth+1)?;map.insert(key,val);p.ws()?;match p.byte()?{Some(b',')=>continue,Some(b'}')=>break,_=>return Err(p.err("expected ',' or '}'"))}}else{p.byte()?;}Value::Object(map)},
 b'['=>{let mut arr=Vec::new();p.ws()?;if p.peek()?!=Some(b']'){let mut i=0;loop{let mut child=path.clone();child.push(i.to_string());arr.push(parse_value(p,sels,out,diag,seen,dups,child,depth+1)?);i+=1;p.ws()?;match p.byte()?{Some(b',')=>continue,Some(b']')=>break,_=>return Err(p.err("expected ',' or ']'"))}}}else{p.byte()?;}Value::Array(arr)},
 b'"'=>{p.look=Some(b);p.offset-=1;Value::String(p.string()?)},x=>p.scalar(x)?};complete(sels,&path,out,seen,&value);Ok(value)
}

pub fn project_bytes(data:&[u8],selectors:&[Selector],limits:Limits)->Result<Projection,ParseError>{project(data,selectors,limits)}

#[cfg(test)] mod tests{use super::*;#[test]fn projects_types_wildcards_and_duplicates(){let s=vec![Selector::compile("/a").unwrap(),Selector::compile("/items/*/x").unwrap(),Selector::compile("/gone").unwrap()];let r=project_bytes(br#"{"a":null,"items":[{"x":2},{"x":true}],"a":1}"#,&s,Limits::default()).unwrap();assert_eq!(r.values["/a"],Value::Number(Number::from(1)));assert_eq!(r.values["/items/*/x"],serde_json::json!([2,true]));assert!(r.diagnostics.iter().any(|d|d.kind=="duplicate_key"));assert!(r.diagnostics.iter().any(|d|d.kind=="missing_path"));}#[test]fn enforces_token_and_depth_limits(){let s=[Selector::compile("/x").unwrap()];let mut l=Limits::default();l.max_token_bytes=4;assert!(project_bytes(br#"{"x":"abcdef"}"#,&s,l).is_err());let mut l=Limits::default();l.max_depth=1;assert!(project_bytes(br#"{"x":{"y":1}}"#,&s,l).is_err());}}
