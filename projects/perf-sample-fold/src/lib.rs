use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sample { pub pid: u32, pub tid: u32, pub event: String, pub weight: u64, pub frames: Vec<String> }
#[derive(Clone, Debug)]
pub struct Limits { pub max_line_bytes: usize, pub max_frames: usize, pub max_frame_bytes: usize }
impl Default for Limits { fn default() -> Self { Self { max_line_bytes: 64*1024, max_frames: 512, max_frame_bytes: 4096 } } }
#[derive(Debug, Eq, PartialEq)]
pub struct Diagnostic { pub line: usize, pub message: String }

/// Format: `pid tid event weight frame;frame;...`, whitespace separates the first four fields.
pub fn parse<R: BufRead>(reader: R, limits: &Limits) -> (Vec<Sample>, Vec<Diagnostic>) {
 let mut samples=Vec::new(); let mut errors=Vec::new();
 for (idx,line) in reader.split(b'\n').enumerate() { let n=idx+1; let bytes=match line {Ok(x)=>x,Err(e)=>{errors.push(Diagnostic{line:n,message:e.to_string()});continue}};
  if bytes.len()>limits.max_line_bytes { errors.push(Diagnostic{line:n,message:"line exceeds byte limit".into()});continue }
  let s=match std::str::from_utf8(&bytes){Ok(x)=>x.trim(),Err(_)=>{errors.push(Diagnostic{line:n,message:"invalid UTF-8".into()});continue}};
  if s.is_empty() || s.starts_with('#'){continue}
  let mut p=s.splitn(4,char::is_whitespace).filter(|x|!x.is_empty());
  let fields:Vec<&str>=p.by_ref().take(4).collect();
  if fields.len()!=4 {errors.push(Diagnostic{line:n,message:"expected pid tid event weight and frames".into()});continue}
  let (pid,tid,weight) = match (fields[0].parse(),fields[1].parse(),fields[3].split_once(' ')) { (Ok(a),Ok(b),Some((w,_)))=>match w.parse(){Ok(c)=>(a,b,c),Err(_)=>{errors.push(Diagnostic{line:n,message:"invalid weight".into()});continue}}, _=>{errors.push(Diagnostic{line:n,message:"invalid pid, tid, or missing frames".into()});continue} };
  let tail=fields[3].split_once(' ').map(|x|x.1).unwrap_or(""); let _=weight;
  let mut parts=fields[2..3].iter(); let event=parts.next().unwrap().to_string();
  let frame_text=tail.trim(); let frames:Vec<String>=frame_text.split(';').map(str::trim).filter(|x|!x.is_empty()).map(str::to_string).collect();
  if frames.is_empty() || frames.len()>limits.max_frames || frames.iter().any(|f|f.len()>limits.max_frame_bytes) {errors.push(Diagnostic{line:n,message:"invalid or over-limit frame list".into()});continue}
  samples.push(Sample{pid,tid,event,weight,frames});
 }
 (samples,errors)
}
#[derive(Clone, Debug, Default)] pub struct Filter { pub pid: Option<u32>, pub tid: Option<u32>, pub event: Option<String> }
#[derive(Clone, Debug, Default)] struct Node { inclusive:u64, self_cost:u64, children:BTreeMap<String,Node> }
#[derive(Clone, Debug, Default)] pub struct Aggregator { root:Node }
impl Aggregator {
 pub fn add(&mut self,s:&Sample, normalize: bool) { let mut node=&mut self.root; for f in &s.frames { let key=if normalize {f.trim().to_string()} else {f.clone()}; node=node.children.entry(key).or_default(); node.inclusive=node.inclusive.saturating_add(s.weight); } node.self_cost=node.self_cost.saturating_add(s.weight); }
 pub fn from_samples<'a>(samples: impl IntoIterator<Item=&'a Sample>, filter:&Filter, normalize:bool)->Self { let mut a=Self::default(); for s in samples {if filter.pid.is_none_or(|x|x==s.pid)&&filter.tid.is_none_or(|x|x==s.tid)&&filter.event.as_ref().is_none_or(|x|x==&s.event){a.add(s,normalize)}} a }
 pub fn total(&self)->u64 {self.root.children.values().map(|n|n.inclusive).sum()}
 pub fn collapsed<W:Write>(&self,mut w:W)->io::Result<()> {fn walk<W:Write>(w:&mut W,n:&Node,path:&mut Vec<String>)->io::Result<()> {if n.self_cost>0 {writeln!(w,"{} {}",path.join(";"),n.self_cost)?} for (f,c) in &n.children {path.push(f.clone());walk(w,c,path)?;path.pop();}Ok(())} for (f,n) in &self.root.children {walk(&mut w,n,&mut vec![f.clone()])?} Ok(())}
 pub fn json<W:Write>(&self,mut w:W)->io::Result<()> {w.write_all(b"{")?;let mut first=true;fn emit<W:Write>(w:&mut W,n:&Node,path:&mut Vec<String>,first:&mut bool)->io::Result<()> {if n.self_cost>0 {if !*first {w.write_all(b",")?}*first=false;write!(w,"\"{}\":{{\"inclusive\":{},\"self\":{}}}",escape(&path.join(";")),n.inclusive,n.self_cost)?}for(f,c)in &n.children{path.push(f.clone());emit(w,c,path,first)?;path.pop();}Ok(())}for(f,n)in &self.root.children{emit(&mut w,n,&mut vec![f.clone()],&mut first)?}w.write_all(b"}\n")}
}
fn escape(s:&str)->String{s.replace('\\',"\\\\").replace('"',"\\\"").replace('\n',"\\n")}
#[cfg(test)] mod tests {use super::*;#[test]fn folds_and_filters(){let input=b"1 2 cycles 3 root;leaf\n1 3 cycles 4 root;leaf\n";let(s,e)=parse(&input[..],&Limits::default());assert!(e.is_empty());let a=Aggregator::from_samples(&s,&Filter{tid:Some(2),..Filter::default()},false);assert_eq!(a.total(),3);let mut out=Vec::new();a.collapsed(&mut out).unwrap();assert_eq!(out,b"root;leaf 3\n");}}
