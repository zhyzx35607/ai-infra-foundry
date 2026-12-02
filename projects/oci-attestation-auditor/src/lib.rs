use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

pub const MAX_INPUT_BYTES: usize = 1_048_576;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding { pub code: String, pub severity: String, pub path: String, pub message: String }
#[derive(Debug, Serialize)]
pub struct Report { pub findings: Vec<Finding>, pub policy_passed: bool, pub complete: bool }
#[derive(Debug, Deserialize)]
pub struct Policy {
    #[serde(default)] pub required_predicates: Vec<String>,
    #[serde(default)] pub required_builders: Vec<String>,
    #[serde(default)] pub source_revision: Option<String>,
}

fn finding(out: &mut Vec<Finding>, code: &str, path: &str, msg: &str) {
    out.push(Finding { code: code.into(), severity: "error".into(), path: path.into(), message: msg.into() });
}
fn valid_digest(s: &str) -> bool {
    let Some((alg, hex)) = s.split_once(':') else { return false };
    alg == "sha256" && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}
fn depth_ok(v: &Value, depth: usize) -> bool {
    if depth > MAX_DEPTH { return false }
    match v { Value::Array(a) => a.iter().all(|x| depth_ok(x, depth+1)), Value::Object(o) => o.values().all(|x| depth_ok(x, depth+1)), _ => true }
}
pub fn audit(input: &[u8]) -> Report {
    let mut findings = Vec::new();
    if input.len() > MAX_INPUT_BYTES { finding(&mut findings,"input_too_large","$","input exceeds 1 MiB"); return Report{findings,policy_passed:false,complete:false} }
    let root: Value = match serde_json::from_slice(input) { Ok(v)=>v, Err(_)=>{finding(&mut findings,"malformed_json","$","input is not valid JSON"); return Report{findings,policy_passed:false,complete:false}} };
    if !depth_ok(&root,0) { finding(&mut findings,"depth_limit","$","JSON nesting exceeds 64 levels"); return Report{findings,policy_passed:false,complete:false} }
    let expected = root.get("manifest_digests").and_then(Value::as_array).cloned().unwrap_or_default();
    let policy: Policy = root.get("policy").cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or(Policy{required_predicates:vec![],required_builders:vec![],source_revision:None});
    let envs = root.get("envelopes").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut seen_pred = BTreeSet::new(); let mut seen_builder = BTreeSet::new(); let mut complete = true;
    for (i,e) in envs.iter().enumerate() {
        let base=format!("$.envelopes[{i}]");
        if e.get("payloadType").and_then(Value::as_str)!=Some("application/vnd.in-toto+json") || e.get("payload").and_then(Value::as_str).is_none() || e.get("signatures").and_then(Value::as_array).is_none() { finding(&mut findings,"malformed_envelope",&base,"expected DSSE payloadType, payload, and signatures"); continue }
        let encoded=e["payload"].as_str().unwrap();
        // DSSE payloads are base64; decode using a strict local alphabet and padding check.
        let decoded=match decode_base64(encoded) {Some(b)=>b,None=>{finding(&mut findings,"malformed_payload",&format!("{base}.payload"),"payload is not valid base64");continue}};
        let stmt: Value=match serde_json::from_slice(&decoded){Ok(v)=>v,Err(_)=>{finding(&mut findings,"malformed_statement",&format!("{base}.payload"),"decoded payload is not JSON");continue}};
        let pred=stmt.get("predicateType").and_then(Value::as_str).unwrap_or(""); if !pred.is_empty(){seen_pred.insert(pred.to_owned());}
        let builder=stmt.pointer("/predicate/runDetails/builder/id").and_then(Value::as_str).unwrap_or(""); if !builder.is_empty(){seen_builder.insert(builder.to_owned());}
        let subjects=stmt.get("subject").and_then(Value::as_array);
        if subjects.is_none(){finding(&mut findings,"missing_subjects",&format!("{base}.payload.subject"),"statement subject must be an array");complete=false;continue}
        for (j,s) in subjects.unwrap().iter().enumerate(){
            let path=format!("{base}.payload.subject[{j}].digest");
            let Some(digs)=s.get("digest").and_then(Value::as_object) else {finding(&mut findings,"missing_digest",&path,"subject digest object is missing");complete=false;continue};
            let digest=digs.get("sha256").and_then(Value::as_str).map(|h|format!("sha256:{h}"));
            let Some(d)=digest else {finding(&mut findings,"missing_digest",&path,"sha256 digest is missing");complete=false;continue};
            if !valid_digest(&d){finding(&mut findings,"invalid_digest",&path,"sha256 digest must contain 64 hexadecimal characters");continue}
            if !expected.is_empty() && !expected.iter().any(|x|x.as_str()==Some(&d)){finding(&mut findings,"subject_mismatch",&path,&format!("subject {d} is not one of the supplied manifest digests"));}
        }
        if let Some(rev)=policy.source_revision.as_deref(){ let actual=stmt.pointer("/predicate/buildDefinition/externalParameters/source/revision").and_then(Value::as_str).or_else(||stmt.pointer("/predicate/source/revision").and_then(Value::as_str)); if actual!=Some(rev){finding(&mut findings,"source_revision_mismatch",&format!("{base}.payload.predicate"),"source revision does not satisfy policy");} }
    }
    if envs.is_empty(){complete=false; finding(&mut findings,"no_attestations","$.envelopes","no attestations were supplied");}
    for p in policy.required_predicates {if !seen_pred.contains(&p){finding(&mut findings,"required_predicate_missing","$.policy.required_predicates",&format!("required predicate {p} was not found"));}}
    for b in policy.required_builders {if !seen_builder.contains(&b){finding(&mut findings,"required_builder_missing","$.policy.required_builders",&format!("required builder {b} was not found"));}}
    findings.sort_by(|a,b|(&a.path,&a.code,&a.message).cmp(&(&b.path,&b.code,&b.message)));
    let policy_passed=findings.iter().all(|f| !f.code.starts_with("required_") && f.code!="source_revision_mismatch");
    Report{findings,policy_passed,complete}
}
fn decode_base64(s:&str)->Option<Vec<u8>>{
    let mut out=Vec::new();let mut acc=0u32;let mut bits=0;let mut pad=false;
    for c in s.bytes(){
        if c==b'=' {pad=true;continue}
        if pad{return None}
        let v=match c{b'A'..=b'Z'=>c-b'A',b'a'..=b'z'=>c-b'a'+26,b'0'..=b'9'=>c-b'0'+52,b'+'=>62,b'/'=>63,_=>return None};acc=(acc<<6)|v as u32;bits+=6;if bits>=8{bits-=8;out.push((acc>>bits) as u8);acc &= (1<<bits)-1;}
    }
    if bits==6 || (bits>0 && acc!=0) {return None} Some(out)
}
