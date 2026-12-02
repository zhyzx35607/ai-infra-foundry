use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;

pub const MAX_LINE_BYTES: usize = 64 * 1024;
pub const MAX_OPERATIONS: usize = 100_000;
pub const MAX_KEY_BYTES: usize = 1024;
pub const MAX_VALUE_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "op")]
pub enum OperationKind {
    Put { value: String, #[serde(default)] version: Option<u64> },
    Get { #[serde(default)] version: Option<u64> },
    Head { #[serde(default)] version: Option<u64> },
    Delete { #[serde(default)] version: Option<u64> },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Operation {
    pub id: String,
    pub key: String,
    pub client: String,
    pub time: u64,
    #[serde(flatten)]
    pub kind: OperationKind,
    #[serde(default)]
    pub observed: Option<String>,
    #[serde(default)]
    pub after: Vec<String>,
}

impl Operation {
    fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() || self.id.len() > 128 { return Err("id must contain 1..=128 bytes".into()); }
        if self.key.is_empty() || self.key.len() > MAX_KEY_BYTES { return Err(format!("key must contain 1..={MAX_KEY_BYTES} bytes")); }
        if self.client.is_empty() || self.client.len() > 128 { return Err("client must contain 1..=128 bytes".into()); }
        if self.after.len() > 64 { return Err("after may contain at most 64 operation ids".into()); }
        if let OperationKind::Put { value, .. } = &self.kind {
            if value.len() > MAX_VALUE_BYTES { return Err(format!("value exceeds {MAX_VALUE_BYTES} bytes")); }
        }
        if self.observed.as_ref().is_some_and(|v| v.len() > MAX_VALUE_BYTES) { return Err("observed value too large".into()); }
        Ok(())
    }
    fn is_read(&self) -> bool { matches!(self.kind, OperationKind::Get { .. } | OperationKind::Head { .. }) }
    fn requested_version(&self) -> Option<u64> { match self.kind { OperationKind::Get { version } | OperationKind::Head { version } | OperationKind::Delete { version } | OperationKind::Put { version, .. } => version } }
}

pub fn parse_jsonl<R: BufRead>(reader: R) -> Result<Vec<Operation>, String> {
    let mut out = Vec::new();
    let mut ids = BTreeSet::new();
    for (line_no, line) in reader.lines().enumerate() {
        let line_no = line_no + 1;
        let line = line.map_err(|e| format!("line {line_no}: {e}"))?;
        if line.len() > MAX_LINE_BYTES { return Err(format!("line {line_no} exceeds {MAX_LINE_BYTES} bytes")); }
        if line.trim().is_empty() { continue; }
        if out.len() == MAX_OPERATIONS { return Err(format!("operation count exceeds {MAX_OPERATIONS}")); }
        let op: Operation = serde_json::from_str(&line).map_err(|e| format!("line {line_no}: {e}"))?;
        op.validate().map_err(|e| format!("line {line_no}: {e}"))?;
        if !ids.insert(op.id.clone()) { return Err(format!("line {line_no}: duplicate operation id {}", op.id)); }
        out.push(op);
    }
    for op in &out { for dep in &op.after { if !ids.contains(dep) { return Err(format!("operation {} references unknown predecessor {dep}", op.id)); } } }
    Ok(out)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Profile { #[default] Strong, ReadAfterWrite, Eventual }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyKind { StaleRead, ReadAfterWriteViolation, NonMonotonicRead, LostUpdate, UnexpectedVisibility, DeleteNotVisible }
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding { pub kind: AnomalyKind, pub key: String, pub operations: Vec<String>, pub detail: String }
#[derive(Clone, Debug, Serialize)]
pub struct Report { pub profile: Profile, pub operations: usize, pub findings: Vec<Finding> }

pub fn analyze(ops: &[Operation], profile: Profile) -> Report {
    let by_id: BTreeMap<&str, &Operation> = ops.iter().map(|o| (o.id.as_str(), o)).collect();
    let mut keys: BTreeMap<&str, Vec<&Operation>> = BTreeMap::new();
    for op in ops { keys.entry(&op.key).or_default().push(op); }
    let mut findings = Vec::new();
    for (key, mut history) in keys {
        history.sort_by(|a,b| (a.time, &a.id).cmp(&(b.time, &b.id)));
        let mut writes: Vec<(&Operation, Option<String>, bool)> = Vec::new();
        let mut read_versions: BTreeMap<&str, usize> = BTreeMap::new();
        let mut last_read: BTreeMap<&str, usize> = BTreeMap::new();
        for op in history {
            let prior_visible = writes.iter().rposition(|(w,_,_)| happens_before(w, op, &by_id));
            match &op.kind {
                OperationKind::Put { value, version } => {
                    if let Some(v) = version { if writes.iter().any(|(w,_,_)| w.requested_version()==Some(*v) && happens_before(w,op,&by_id)) {
                        let old = writes.iter().find(|(w,_,_)| w.requested_version()==Some(*v)).map(|(w,_,_)| w.id.clone()).unwrap_or_default();
                        findings.push(finding(AnomalyKind::LostUpdate,key,&[&old,&op.id],"version identifier was overwritten"));
                    }}
                    writes.push((op,Some(value.clone()),false));
                }
                OperationKind::Delete { version } => {
                    let val = version.and_then(|v| writes.iter().find(|(w,_,_)| w.requested_version()==Some(v)).and_then(|(_,val,_)| val.clone()));
                    writes.push((op,val,true));
                }
                _ if op.is_read() => {
                    let requested=op.requested_version();
                    let visible = if profile == Profile::Strong { prior_visible } else { writes.iter().rposition(|(w,_,_)| w.client == op.client && happens_before(w, op, &by_id)) };
                    if let Some(expected_idx)=visible {
                        let expected_idx=requested.and_then(|v| writes.iter().rposition(|(w,_,_)| w.requested_version()==Some(v))).unwrap_or(expected_idx);
                        let expected=&writes[expected_idx];
                        let observed=op.observed.as_deref();
                        if expected.2 && observed.is_some() {
                            findings.push(finding(AnomalyKind::DeleteNotVisible,key,&[expected.0.id.as_str(),op.id.as_str()],"read returned a value after a visible delete"));
                        } else if !expected.2 && observed != expected.1.as_deref() {
                            let kind=if prior_visible.is_some_and(|idx| idx==expected_idx) { AnomalyKind::ReadAfterWriteViolation } else { AnomalyKind::StaleRead };
                            findings.push(finding(kind,key,&[expected.0.id.as_str(),op.id.as_str()],"observed value differs from the latest visible write"));
                        }
                        let prior=last_read.insert(op.client.as_str(),expected_idx);
                        if prior.is_some_and(|p| p>expected_idx) { findings.push(finding(AnomalyKind::NonMonotonicRead,key,&[writes[prior.unwrap()].0.id.as_str(),expected.0.id.as_str(),op.id.as_str()],"client observed an older version after a newer version")); }
                        read_versions.insert(op.client.as_str(),expected_idx);
                    } else if op.observed.is_some() && writes.iter().all(|(w,_,_)| !happens_before(w,op,&by_id)) && profile == Profile::Strong {
                        findings.push(finding(AnomalyKind::UnexpectedVisibility,key,&[op.id.as_str()],"read returned a value without a preceding visible write"));
                    }
                }
                _ => {}
            }
        }
        let _ = read_versions;
    }
    findings.sort_by(|a,b| (&a.key,&a.operations,format!("{:?}",a.kind)).cmp(&(&b.key,&b.operations,format!("{:?}",b.kind))));
    findings.dedup_by(|a,b| a.kind==b.kind && a.key==b.key && a.operations==b.operations);
    Report { profile, operations: ops.len(), findings }
}

fn happens_before(a: &Operation, b: &Operation, by_id: &BTreeMap<&str,&Operation>) -> bool {
    if a.client == b.client && (a.time < b.time || (a.time == b.time && a.id < b.id)) { return true; }
    let mut stack=b.after.clone(); let mut seen=BTreeSet::new();
    while let Some(id)=stack.pop() {
        if id==a.id { return true; }
        if seen.insert(id.clone()) {
            if let Some(parent)=by_id.get(id.as_str()) { stack.extend(parent.after.iter().cloned()); }
        }
    }
    false
}
fn finding(kind: AnomalyKind,key:&str,ids:&[&str],detail:&str)->Finding { Finding{kind,key:key.into(),operations:ids.iter().map(|s|s.to_string()).collect(),detail:detail.into()} }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parser_bounds_and_dependencies() {
        assert!(parse_jsonl("{\"id\":\"r\",\"key\":\"k\",\"client\":\"c\",\"time\":1,\"op\":\"get\",\"after\":[\"missing\"]}\n".as_bytes()).is_err());
        assert!(parse_jsonl(format!("{{\"id\":\"p\",\"key\":\"k\",\"client\":\"c\",\"time\":1,\"op\":\"put\",\"value\":\"{}\"}}", "x".repeat(MAX_VALUE_BYTES+1)).as_bytes()).is_err());
    }
    #[test]
    fn explicit_write_order_makes_short_stale_read_witness() {
        let trace=parse_jsonl(br#"{"id":"p","key":"k","client":"a","time":1,"op":"put","value":"v1"}
{"id":"r","key":"k","client":"b","time":2,"op":"get","observed":"old","after":["p"]}"#.as_slice()).unwrap();
        let report=analyze(&trace,Profile::Strong);
        assert_eq!(report.findings[0].kind,AnomalyKind::ReadAfterWriteViolation);
        assert_eq!(report.findings[0].operations,vec!["p","r"]);
    }
}
