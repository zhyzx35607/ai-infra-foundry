use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, env, fs, process};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Batch {
    version: u32,
    samples: Vec<Sample>,
    #[serde(default)]
    padding_id: Option<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Sample {
    id: String,
    text: String,
    tokens: Vec<Token>,
    #[serde(default)]
    source_spans: Vec<Span>,
    #[serde(default)]
    token_budget: Option<usize>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    original_text_len: Option<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Token { id: u32, offset: Span, #[serde(default)] special: bool, #[serde(default)] padding: bool }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Span { start: usize, end: usize }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Finding { sample: String, code: String, token_index: Option<usize>, span: Option<Span>, message: String }

fn audit(batch: &Batch) -> Vec<Finding> {
 let mut out=Vec::new();
 let mut width=0;
 for s in &batch.samples { width=width.max(s.tokens.len()); }
 for s in &batch.samples {
  let mut previous=0usize;
  for (i,t) in s.tokens.iter().enumerate() {
   let span=&t.offset;
   if span.start>span.end || span.end>s.text.len() || !s.text.is_char_boundary(span.start.min(s.text.len())) || !s.text.is_char_boundary(span.end.min(s.text.len())) {
    out.push(f(s,"invalid_offset",Some(i),Some(span.clone()),"offset is out of bounds or not a UTF-8 boundary")); continue;
   }
   if !t.padding && span.start<previous { out.push(f(s,"non_monotonic_offset",Some(i),Some(span.clone()),"token offsets overlap or move backwards")); }
   if !t.padding && !t.special && span.start==span.end { out.push(f(s,"empty_token_span",Some(i),Some(span.clone()),"non-special token has an empty source span")); }
   previous=previous.max(span.end);
   if t.padding && (batch.padding_id!=Some(t.id) || span.start!=span.end) { out.push(f(s,"invalid_padding",Some(i),Some(span.clone()),"padding token must use the batch padding ID and an empty span")); }
  }
  if let Some(budget)=s.token_budget { if s.tokens.iter().filter(|t|!t.padding).count()>budget { out.push(f(s,"token_budget_exceeded",None,None,&format!("{} non-padding tokens exceed budget {budget}",s.tokens.iter().filter(|t|!t.padding).count()))); } }
  let content:Vec<_>=s.tokens.iter().filter(|t|!t.special&&!t.padding).collect();
  let mut cursor=0;
  for t in content { if t.offset.start>cursor { out.push(f(s,"uncovered_text",None,Some(Span{start:cursor,end:t.offset.start}),"source text is not covered by tokens")); } cursor=cursor.max(t.offset.end); }
  let limit=if s.truncated { s.original_text_len.unwrap_or(s.text.len()) } else { s.text.len() };
  if cursor<limit && !s.text.is_empty() { out.push(f(s,if s.truncated{"truncated_span"}else{"uncovered_text"},None,Some(Span{start:cursor,end:limit}),if s.truncated{"text was lost at the truncation boundary"}else{"trailing source text is not covered by tokens"})); }
  for span in &s.source_spans { if span.start>span.end || span.end>s.text.len() { out.push(f(s,"invalid_source_span",None,Some(span.clone()),"source span is out of bounds")); } }
 }
 if width>0 { for s in &batch.samples { if s.tokens.len()!=width { out.push(f(s,"inconsistent_padding",None,None,&format!("sample has {} tokens, batch width is {width}",s.tokens.len()))); } } }
 out.sort(); out
}
fn f(s:&Sample,code:&str,token_index:Option<usize>,span:Option<Span>,message:&str)->Finding { Finding{sample:s.id.clone(),code:code.into(),token_index,span,message:message.into()} }
fn read(path:&str)->Result<Batch,String>{let x=fs::read_to_string(path).map_err(|e|e.to_string())?;serde_json::from_str(&x).map_err(|e|e.to_string())}
fn run()->Result<(),String>{let a:Vec<String>=env::args().collect(); if a.len()<3{return Err("usage: tokenizer-audit validate SNAPSHOT.json | diff BEFORE.json AFTER.json".into())} match a[1].as_str(){"validate"=>{let b=read(&a[2])?;if b.version!=1{return Err("unsupported schema version".into())} println!("{}",serde_json::to_string_pretty(&audit(&b)).unwrap());},"diff"=>{if a.len()!=4{return Err("usage: tokenizer-audit diff BEFORE.json AFTER.json".into())}let x=read(&a[2])?;let y=read(&a[3])?;let mut set=BTreeSet::new();for f in audit(&x){set.insert(("before",f));}for f in audit(&y){set.insert(("after",f));}for (stage,f) in set {println!("{}",serde_json::to_string(&serde_json::json!({"stage":stage,"finding":f})).unwrap());}},_=>return Err("unknown command".into())} Ok(())}
fn main(){if let Err(e)=run(){eprintln!("{e}");process::exit(2)}}

#[cfg(test)] mod tests {
 use super::*;
 fn tok(id:u32,start:usize,end:usize)->Token{Token{id,offset:Span{start,end},special:false,padding:false}}
 #[test] fn unicode_and_exact_boundary_are_valid(){let b=Batch{version:1,padding_id:None,samples:vec![Sample{id:"s".into(),text:"éx".into(),tokens:vec![tok(1,0,2),tok(2,2,3)],source_spans:vec![],token_budget:Some(2),truncated:false,original_text_len:None}]};assert!(audit(&b).is_empty());}
 #[test] fn reports_precise_truncation_and_empty_is_valid(){let empty=Sample{id:"empty".into(),text:"".into(),tokens:vec![],source_spans:vec![],token_budget:None,truncated:false,original_text_len:None};let cut=Sample{id:"cut".into(),text:"abc".into(),tokens:vec![tok(1,0,2)],source_spans:vec![],token_budget:Some(1),truncated:true,original_text_len:Some(3)};let b=Batch{version:1,padding_id:None,samples:vec![empty,cut]};let fs=audit(&b);assert!(fs.iter().any(|x|x.sample=="cut"&&x.code=="truncated_span"&&x.span==Some(Span{start:2,end:3})));}
 #[test] fn padding_special_and_budget_are_checked(){let s=Sample{id:"p".into(),text:"a".into(),tokens:vec![tok(1,0,1),Token{id:9,offset:Span{start:0,end:0},special:true,padding:false},Token{id:8,offset:Span{start:0,end:0},special:false,padding:true}],source_spans:vec![],token_budget:Some(1),truncated:false,original_text_len:None};let b=Batch{version:1,padding_id:Some(9),samples:vec![s]};let fs=audit(&b);assert!(fs.iter().any(|x|x.code=="invalid_padding"));assert!(fs.iter().any(|x|x.code=="token_budget_exceeded"));}
}
