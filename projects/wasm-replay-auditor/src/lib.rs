use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Import { pub module: String, pub name: String, #[serde(default)] pub seeded: bool }
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Call { pub module: String, pub name: String, #[serde(default)] pub args: Value, #[serde(default)] pub result: Value, #[serde(default)] pub offset: u64 }
#[derive(Debug, Clone, Serialize)]
pub struct Finding { pub code: &'static str, pub severity: &'static str, pub message: String, pub trace_offset: Option<u64>, pub import: Option<String>, pub position: Option<usize> }
#[derive(Debug, Serialize)]
pub struct Report { pub calls: usize, pub findings: Vec<Finding> }
#[derive(Debug, Clone, Copy)]
pub struct Limits { pub bytes: usize, pub line_bytes: usize, pub calls: usize }
impl Default for Limits { fn default() -> Self { Self { bytes: 16*1024*1024, line_bytes: 256*1024, calls: 200_000 } } }

pub fn parse_trace<R: Read>(reader: R, limits: Limits) -> Result<Vec<Call>, String> {
    let mut input = Vec::new(); reader.take(limits.bytes as u64 + 1).read_to_end(&mut input).map_err(|e| e.to_string())?;
    if input.len() > limits.bytes { return Err("resource_limit_bytes".into()); }
    let mut calls = Vec::new();
    for (n, line) in input.split(|b| *b == b'\n').enumerate() {
        if line.is_empty() { continue; }
        if line.len() > limits.line_bytes { return Err(format!("resource_limit_line:{}", n+1)); }
        if calls.len() >= limits.calls { return Err("resource_limit_calls".into()); }
        let c: Call = serde_json::from_slice(line).map_err(|e| format!("malformed_line_{}:{}", n+1, e))?;
        calls.push(c);
    }
    Ok(calls)
}
fn class(i: &Import) -> (&'static str, bool) {
    let n = format!("{}.{}", i.module.to_lowercase(), i.name.to_lowercase());
    if i.seeded { return ("seeded", true); }
    if ["clock", "time", "now", "timestamp", "performance.now"].iter().any(|s| n.contains(s)) { ("clock", false) }
    else if ["random", "rand", "getrandom", "crypto"].iter().any(|s| n.contains(s)) { ("randomness", false) }
    else if ["filesystem", "fs.", "read_file", "write_file"].iter().any(|s| n.contains(s)) { ("filesystem", false) }
    else if ["http", "network", "socket", "fetch"].iter().any(|s| n.contains(s)) { ("network", false) }
    else { ("unknown", true) }
}
pub fn analyze(imports: &[Import], calls: &[Call]) -> Report {
    let map: BTreeMap<_,_> = imports.iter().map(|i| ((i.module.as_str(),i.name.as_str()),i)).collect();
    let mut findings = Vec::new();
    for i in imports { let (kind, deterministic) = class(i); if !deterministic { findings.push(Finding { code:"NONDETERMINISTIC_IMPORT", severity:"warning", message:format!("{} import may vary across replay ({kind})",i.name), trace_offset:None, import:Some(format!("{}.{}",i.module,i.name)), position:None }); } }
    for (pos,c) in calls.iter().enumerate() { if !map.contains_key(&(c.module.as_str(),c.name.as_str())) { findings.push(Finding { code:"UNDECLARED_IMPORT_CALL", severity:"error", message:"trace calls an import absent from module metadata".into(), trace_offset:Some(c.offset), import:Some(format!("{}.{}",c.module,c.name)), position:Some(pos) }); } }
    Report { calls:calls.len(), findings }
}
pub fn compare(left: &[Call], right: &[Call]) -> Option<Finding> {
    for i in 0..left.len().min(right.len()) { let (a,b)=(&left[i],&right[i]); let imp=format!("{}.{}",a.module,a.name); let base=|msg: String| Finding { code:"REPLAY_DIVERGENCE", severity:"error", message:msg, trace_offset:Some(b.offset), import:Some(imp.clone()), position:Some(i) };
        if a.module!=b.module || a.name!=b.name { return Some(base("call ordering or identity differs".into())); }
        if a.args!=b.args { return Some(base("call arguments differ".into())); }
        if a.result!=b.result { return Some(base("call results differ".into())); }
    }
    if left.len()!=right.len() { let c=left.get(right.len()).or_else(||right.get(left.len())).unwrap(); return Some(Finding { code:"REPLAY_DIVERGENCE",severity:"error",message:"call sequence lengths differ".into(),trace_offset:Some(c.offset),import:Some(format!("{}.{}",c.module,c.name)),position:Some(left.len().min(right.len())) }); }
    None
}
