use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_OPERATIONS: usize = 100_000;
pub const MAX_TENSORS: usize = 1_000_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub capacity_bytes: u64,
    pub operations: Vec<Operation>,
    pub tensors: Vec<Tensor>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Operation { pub id: String, #[serde(default)] pub depends_on: Vec<String> }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tensor {
    pub id: String,
    pub bytes: u64,
    #[serde(default = "default_alignment")] pub alignment: u64,
    pub produced_by: String,
    #[serde(default)] pub consumed_by: Vec<String>,
    #[serde(default)] pub persistent: bool,
}
fn default_alignment() -> u64 { 1 }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Peak { pub bytes: u64, pub operation: String, pub live_tensors: Vec<String> }
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Plan {
    pub peak_bytes: u64,
    pub fits: bool,
    pub critical_live_set: Vec<String>,
    pub peak_operation: String,
    pub reserved_bytes: u64,
    pub fragmentation_bytes: u64,
    pub reuse_count: usize,
    pub placements: Vec<Placement>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Placement { pub tensor: String, pub offset: u64, pub bytes: u64, pub start: usize, pub end: usize, pub reused: bool }
#[derive(Clone, Debug, Serialize)]
pub struct Report { pub schema_version: u32, pub baseline: Plan, pub reuse: Plan }

impl Workload {
    pub fn report(&self) -> Result<Report, String> {
        let order = self.order()?;
        let positions: BTreeMap<&str, usize> = order.iter().enumerate().map(|(p, &i)| (self.operations[i].id.as_str(), p)).collect();
        let mut ids = BTreeSet::new();
        let mut intervals = Vec::with_capacity(self.tensors.len());
        for t in &self.tensors {
            if t.id.is_empty() || !ids.insert(t.id.as_str()) { return Err("tensor IDs must be nonempty and unique".into()); }
            if t.bytes == 0 || t.alignment == 0 || !t.alignment.is_power_of_two() { return Err(format!("tensor {} requires positive bytes and power-of-two alignment", t.id)); }
            let start = *positions.get(t.produced_by.as_str()).ok_or_else(|| format!("tensor {} has unknown producer {}", t.id, t.produced_by))?;
            let mut end = start;
            for user in &t.consumed_by {
                let p = *positions.get(user.as_str()).ok_or_else(|| format!("tensor {} has unknown consumer {user}", t.id))?;
                if p < start { return Err(format!("tensor {} is consumed before it is produced", t.id)); }
                end = end.max(p);
            }
            if t.persistent { end = order.len(); }
            intervals.push((start, end));
        }
        let baseline = self.make_plan(&order, &intervals, false)?;
        let reuse = self.make_plan(&order, &intervals, true)?;
        Ok(Report { schema_version: 1, baseline, reuse })
    }
    fn order(&self) -> Result<Vec<usize>, String> {
        if self.operations.is_empty() || self.operations.len() > MAX_OPERATIONS { return Err("operation count must be between 1 and 100000".into()); }
        if self.tensors.len() > MAX_TENSORS { return Err("tensor count exceeds 1000000".into()); }
        let mut map = BTreeMap::new();
        for (i, op) in self.operations.iter().enumerate() { if op.id.is_empty() || map.insert(op.id.as_str(), i).is_some() { return Err("operation IDs must be nonempty and unique".into()); } }
        let mut degree = vec![0usize; self.operations.len()]; let mut out = vec![Vec::new(); degree.len()];
        for (i, op) in self.operations.iter().enumerate() {
            let mut seen = BTreeSet::new();
            for dep in &op.depends_on { let d = *map.get(dep.as_str()).ok_or_else(|| format!("unknown dependency {dep}"))?; if d == i || !seen.insert(d) { return Err(format!("duplicate or self dependency on {}", op.id)); } degree[i] += 1; out[d].push(i); }
        }
        let mut ready = BTreeSet::new(); for (i, d) in degree.iter().enumerate() { if *d == 0 { ready.insert((self.operations[i].id.as_str(), i)); } }
        let mut order = Vec::with_capacity(degree.len());
        while let Some(&(name, i)) = ready.iter().next() { ready.remove(&(name, i)); order.push(i); for &j in &out[i] { degree[j] -= 1; if degree[j] == 0 { ready.insert((self.operations[j].id.as_str(), j)); } } }
        if order.len() != degree.len() { return Err("operation dependencies contain a cycle".into()); } Ok(order)
    }
    fn make_plan(&self, order: &[usize], life: &[(usize, usize)], reuse: bool) -> Result<Plan, String> {
        let mut peak = Peak { bytes: 0, operation: self.operations[order[0]].id.clone(), live_tensors: Vec::new() };
        for point in 0..order.len() {
            let mut live: Vec<usize> = life.iter().enumerate().filter_map(|(i, &(s,e))| (s <= point && point <= e).then_some(i)).collect();
            // At a shared operation boundary, consume/release happens before the operation produces outputs.
            // A tensor consumed by this operation is excluded unless persistent.
            live.retain(|&i| self.tensors[i].persistent || !self.tensors[i].consumed_by.iter().any(|u| u == &self.operations[order[point]].id));
            let mut bytes = 0u64; for &i in &live { bytes = bytes.checked_add(self.tensors[i].bytes).ok_or("live-byte sum overflow")?; }
            if bytes > peak.bytes { peak = Peak { bytes, operation: self.operations[order[point]].id.clone(), live_tensors: live.iter().map(|&i| self.tensors[i].id.clone()).collect() }; }
        }
        let mut placements: Vec<Placement> = Vec::new(); let mut high = 0u64; let mut reuse_count=0;
        let mut by_start: Vec<usize> = (0..self.tensors.len()).collect(); by_start.sort_by_key(|&i| (life[i].0, self.tensors[i].id.as_str()));
        for i in by_start {
            let t=&self.tensors[i]; let (start,end)=life[i];
            let offset = if reuse {
                let mut candidates=vec![0]; for p in &placements { candidates.push(p.offset.checked_add(p.bytes).ok_or("placement overflow")?); }
                candidates.sort_unstable(); candidates.dedup();
                let mut found=None;
                for c in candidates { let x=align_up(c,t.alignment).ok_or("alignment overflow")?; let stop=x.checked_add(t.bytes).ok_or("placement overflow")?;
                    let conflict=placements.iter().any(|p| x < p.offset.saturating_add(p.bytes) && p.offset < stop && start <= p.end && p.start <= end);
                    if !conflict { found=Some(x); break; }
                } found.ok_or("unable to place tensor")?
            } else { let x=align_up(high,t.alignment).ok_or("alignment overflow")?; high=x.checked_add(t.bytes).ok_or("placement overflow")?; x };
            let stop=offset.checked_add(t.bytes).ok_or("placement overflow")?;
            let reused = reuse && placements.iter().any(|p| p.offset == offset && p.end < start);
            if reused { reuse_count+=1; }
            high=high.max(stop);
            placements.push(Placement { tensor:t.id.clone(), offset, bytes:t.bytes, start,end,reused });
        }
        let fragmentation=high.saturating_sub(peak.bytes);
        Ok(Plan { peak_bytes:peak.bytes, fits:peak.bytes <= self.capacity_bytes, critical_live_set:peak.live_tensors, peak_operation:peak.operation, reserved_bytes:high, fragmentation_bytes:fragmentation, reuse_count, placements })
    }
}
fn align_up(x:u64,a:u64)->Option<u64>{x.checked_add(a-1).map(|v|v & !(a-1))}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Workload { Workload { capacity_bytes: 16, operations: vec![Operation{id:"a".into(),depends_on:vec![]},Operation{id:"b".into(),depends_on:vec!["a".into()]},Operation{id:"c".into(),depends_on:vec!["b".into()]},Operation{id:"d".into(),depends_on:vec!["c".into()]}], tensors: vec![Tensor{id:"x".into(),bytes:10,alignment:8,produced_by:"a".into(),consumed_by:vec!["b".into()],persistent:false},Tensor{id:"y".into(),bytes:12,alignment:4,produced_by:"b".into(),consumed_by:vec!["c".into()],persistent:false},Tensor{id:"z".into(),bytes:7,alignment:1,produced_by:"c".into(),consumed_by:vec!["d".into()],persistent:false}] } }
    #[test] fn hand_checked_baseline_and_reuse() { let r=fixture().report().unwrap(); assert_eq!(r.baseline.peak_bytes,12); assert_eq!(r.reuse.peak_bytes,12); assert_eq!(r.baseline.reserved_bytes,31); assert_eq!(r.reuse.reserved_bytes,24); assert!(r.reuse.reuse_count >= 1); assert_eq!(r.reuse.critical_live_set,vec!["y"]); }
    #[test] fn rejects_invalid_lifetime_and_overflow() { let mut w=fixture(); w.tensors[0].consumed_by=vec!["d".into()]; assert!(w.report().is_ok()); w.tensors[1].bytes=u64::MAX; w.tensors[1].alignment=2; assert!(w.report().is_err()); }
    #[test] fn rejects_consume_before_produce() { let mut w=fixture(); w.tensors[1].consumed_by=vec!["a".into()]; assert!(w.report().unwrap_err().contains("consumed before")); }
}
