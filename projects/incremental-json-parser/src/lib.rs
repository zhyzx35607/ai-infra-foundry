use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Event { StartObject, EndObject, StartArray, EndArray, Key(String), String(String), Number(String), Bool(bool), Null }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError { pub offset: usize, pub message: String }
impl fmt::Display for ParseError { fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result { write!(f,"{} at byte {}",self.message,self.offset) } }
impl std::error::Error for ParseError {}
#[derive(Debug, Clone)]
pub struct Limits { pub max_depth: usize, pub max_token_size: usize, pub max_input_size: usize }
impl Default for Limits { fn default()->Self { Self { max_depth: 256, max_token_size: 16*1024*1024, max_input_size: 1024*1024*1024 } } }

#[derive(Clone, Copy, PartialEq)] enum Expect { Value, ArrayValueOrEnd, ArrayCommaOrEnd, ObjectKeyOrEnd, ObjectColon, ObjectValue, ObjectCommaOrEnd }
#[derive(Clone, Copy)] enum Lex { Normal, String{key:bool, start:usize, escape:bool}, Atom{start:usize} }
pub struct Parser { limits:Limits, offset:usize, total:usize, stack:Vec<Expect>, lex:Lex, token:Vec<u8>, events:Vec<Event>, root_done:bool, failed:bool }
impl Parser {
 pub fn new(limits:Limits)->Self { Self{limits,offset:0,total:0,stack:Vec::new(),lex:Lex::Normal,token:Vec::new(),events:Vec::new(),root_done:false,failed:false} }
 pub fn feed(&mut self, input:&[u8])->Result<Vec<Event>,ParseError> { if self.failed{return Err(self.err("parser is failed"))} self.total=self.total.saturating_add(input.len()); if self.total>self.limits.max_input_size{return self.fail("input limit exceeded")}; for &b in input { if let Err(e)=self.byte(b){return Err(e)} self.offset+=1; } Ok(std::mem::take(&mut self.events)) }
 pub fn finish(&mut self)->Result<Vec<Event>,ParseError> { if self.failed{return Err(self.err("parser is failed"))} if !matches!(self.lex,Lex::Normal) { if matches!(self.lex,Lex::Atom{..}) { self.finish_atom()?; } else { return self.fail("unterminated string") } } if !self.stack.is_empty() || !self.root_done {return self.fail("unexpected end of input")}; Ok(std::mem::take(&mut self.events)) }
 fn err(&self,m:&str)->ParseError{ParseError{offset:self.offset,message:m.into()}}
 fn fail<T>(&mut self,m:&str)->Result<T,ParseError>{self.failed=true;Err(self.err(m))}
 fn top(&self)->Expect{self.stack.last().copied().unwrap_or(Expect::Value)}
 fn value_done(&mut self){if let Some(x)=self.stack.last_mut(){*x=match *x{Expect::ArrayValueOrEnd|Expect::ObjectValue=>if matches!(*x,Expect::ObjectValue){Expect::ObjectCommaOrEnd}else{Expect::ArrayCommaOrEnd},_=>*x}}else{self.root_done=true}}
 fn byte(&mut self,b:u8)->Result<(),ParseError>{
  match self.lex {
   Lex::String{key,start,escape}=>{ if self.token.len()>=self.limits.max_token_size{return self.fail("token limit exceeded")}; self.token.push(b); if escape {self.lex=Lex::String{key,start,escape:false}} else if b==b'\\' {self.lex=Lex::String{key,start,escape:true}} else if b==b'"' { let raw=std::mem::take(&mut self.token); let s=std::str::from_utf8(&raw).map_err(|_|self.err("invalid UTF-8"))?; let decoded:String=serde_json::from_str(s).map_err(|e|ParseError{offset:start+e.column().saturating_sub(1),message:"invalid string escape".into()})?; self.lex=Lex::Normal; if key {self.events.push(Event::Key(decoded)); if let Some(x)=self.stack.last_mut(){*x=Expect::ObjectColon}}else{self.events.push(Event::String(decoded));self.value_done()} } }
   Lex::Atom{start}=>{if b.is_ascii_whitespace()||matches!(b,b','|b']'|b'}'){self.finish_atom()?; return self.byte(b)} else {if self.token.len()>=self.limits.max_token_size{return self.fail("token limit exceeded")};self.token.push(b); let _=start;} }
   Lex::Normal=>{if b.is_ascii_whitespace(){return Ok(())} match self.top(){Expect::ArrayCommaOrEnd=>{if b==b','{*self.stack.last_mut().unwrap()=Expect::ArrayValueOrEnd}else if b==b']'{self.stack.pop();self.events.push(Event::EndArray);self.value_done()}else{return self.fail("expected comma or closing bracket")};return Ok(())},Expect::ObjectCommaOrEnd=>{if b==b','{*self.stack.last_mut().unwrap()=Expect::ObjectKeyOrEnd}else if b==b'}'{self.stack.pop();self.events.push(Event::EndObject);self.value_done()}else{return self.fail("expected comma or closing brace")};return Ok(())},Expect::ObjectColon=>{if b!=b':'{return self.fail("expected colon")};*self.stack.last_mut().unwrap()=Expect::ObjectValue;return Ok(())},Expect::ObjectKeyOrEnd=>{if b==b'}'{self.stack.pop();self.events.push(Event::EndObject);self.value_done();return Ok(())}if b!=b'"'{return self.fail("expected object key")};self.lex=Lex::String{key:true,start:self.offset,escape:false};self.token=vec![b];return Ok(())},Expect::ArrayValueOrEnd=>{if b==b']'{self.stack.pop();self.events.push(Event::EndArray);self.value_done();return Ok(())}},_=>()} if self.root_done&&self.stack.is_empty(){return self.fail("trailing data")}; match b{b'"'=>{self.lex=Lex::String{key:false,start:self.offset,escape:false};self.token=vec![b]},b'{'|b'['=>{if self.stack.len()+1>self.limits.max_depth{return self.fail("depth limit exceeded")};self.value_done();self.stack.push(if b==b'{'{Expect::ObjectKeyOrEnd}else{Expect::ArrayValueOrEnd});self.events.push(if b==b'{'{Event::StartObject}else{Event::StartArray})},b','|b']'|b'}'|b':'=>return self.fail("unexpected punctuation"),_=>{self.lex=Lex::Atom{start:self.offset};self.token=vec![b]}} }
  } Ok(())
 }
 fn finish_atom(&mut self)->Result<(),ParseError>{let raw=std::str::from_utf8(&self.token).map_err(|_|self.err("invalid token"))?.to_owned();self.token.clear();self.lex=Lex::Normal;match raw.as_str(){"true"=>self.events.push(Event::Bool(true)),"false"=>self.events.push(Event::Bool(false)),"null"=>self.events.push(Event::Null),_=>{if serde_json::from_str::<serde_json::Number>(&raw).is_err(){return self.fail("invalid value")};self.events.push(Event::Number(raw))}}self.value_done();Ok(())}
}

#[cfg(test)] mod tests { use super::*; #[test] fn chunks_preserve_events(){let mut p=Parser::new(Limits::default());let mut all=Vec::new();for b in br#"{"a":[1,true,"x"]}"#{all.extend(p.feed(&[*b]).unwrap())}all.extend(p.finish().unwrap());assert_eq!(all,vec![Event::StartObject,Event::Key("a".into()),Event::StartArray,Event::Number("1".into()),Event::Bool(true),Event::String("x".into()),Event::EndArray,Event::EndObject]);} }
