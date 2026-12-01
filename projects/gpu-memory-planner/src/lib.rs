use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Workload {
    pub capacity_bytes: u64,
    pub operations: Vec<Operation>,
    pub tensors: Vec<Tensor>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Operation {
    pub id: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Tensor {
    pub id: String,
    pub bytes: u64,
    #[serde(default = "default_alignment")]
    pub alignment: u64,
    pub produced_by: String,
    #[serde(default)]
    pub consumed_by: Vec<String>,
    #[serde(default)]
    pub persistent: bool,
    #[serde(default)]
    pub may_alias: Vec<String>,
}

fn default_alignment() -> u64 { 1 }

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LiveInterval { pub tensor: String, pub start: usize, pub end: usize }

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BufferPlacement { pub tensor: String, pub offset: u64, pub bytes: u64, pub alignment: u64, pub start: usize, pub end: usize, pub aliases: Option<String> }

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Plan {
    pub schema_version: u32,
    pub feasible: bool,
    pub capacity_bytes: u64,
    pub peak_allocation_bytes: u64,
    pub fragmentation_bytes: u64,
    pub intervals: Vec<LiveInterval>,
    pub placements: Vec<BufferPlacement>,
    pub infeasibility_causes: Vec<String>,
}

impl Workload {
    pub fn plan(&self) -> Result<Plan, String> {
        let mut op_index = BTreeMap::new();
        for (i, op) in self.operations.iter().enumerate() {
            if op.id.is_empty() || op_index.insert(op.id.as_str(), i).is_some() { return Err("operation IDs must be nonempty and unique".into()); }
        }
        if self.operations.is_empty() { return Err("at least one operation is required".into()); }
        let mut indegree = vec![0usize; self.operations.len()];
        let mut outgoing = vec![Vec::new(); self.operations.len()];
        for (i, op) in self.operations.iter().enumerate() {
            let mut seen = BTreeSet::new();
            for dep in &op.depends_on {
                let d = *op_index.get(dep.as_str()).ok_or_else(|| format!("operation {} depends on unknown operation {dep}", op.id))?;
                if d == i || !seen.insert(d) { return Err(format!("invalid duplicate or self dependency on operation {}", op.id)); }
                indegree[i] += 1;
                outgoing[d].push(i);
            }
        }
        let mut order = Vec::with_capacity(self.operations.len());
        let mut ready = BTreeSet::new();
        for (i, degree) in indegree.iter().enumerate() { if *degree == 0 { ready.insert((self.operations[i].id.as_str(), i)); } }
        while let Some(&(name, i)) = ready.iter().next() {
            ready.remove(&(name, i)); order.push(i);
            for &next in &outgoing[i] { indegree[next] -= 1; if indegree[next] == 0 { ready.insert((self.operations[next].id.as_str(), next)); } }
        }
        if order.len() != self.operations.len() { return Err("operation dependencies contain a cycle".into()); }
        let positions = order.iter().enumerate().map(|(pos, &i)| (self.operations[i].id.as_str(), pos)).collect::<BTreeMap<_, _>>();
        let mut tensor_index = BTreeMap::new();
        for (i, tensor) in self.tensors.iter().enumerate() {
            if tensor.id.is_empty() || tensor_index.insert(tensor.id.as_str(), i).is_some() { return Err("tensor IDs must be nonempty and unique".into()); }
            if tensor.bytes == 0 || tensor.alignment == 0 || !tensor.alignment.is_power_of_two() { return Err(format!("tensor {} requires positive size and power-of-two alignment", tensor.id)); }
            if !positions.contains_key(tensor.produced_by.as_str()) { return Err(format!("tensor {} has unknown producer {}", tensor.id, tensor.produced_by)); }
            for user in &tensor.consumed_by { if !positions.contains_key(user.as_str()) { return Err(format!("tensor {} has unknown consumer {user}", tensor.id)); } }
        }
        let mut intervals = Vec::with_capacity(self.tensors.len());
        for tensor in &self.tensors {
            let start = positions[tensor.produced_by.as_str()];
            let mut end = tensor.consumed_by.iter().map(|id| positions[id.as_str()]).max().unwrap_or(start);
            if tensor.persistent { end = self.operations.len(); }
            if tensor.consumed_by.iter().any(|id| positions[id.as_str()] < start) { return Err(format!("tensor {} is consumed before it is produced", tensor.id)); }
            intervals.push(LiveInterval { tensor: tensor.id.clone(), start, end });
        }
        intervals.sort_by(|a, b| (a.start, a.tensor.as_str()).cmp(&(b.start, b.tensor.as_str())));
        let mut placements: Vec<BufferPlacement> = Vec::new();
        let mut causes = Vec::new();
        let mut maximum = 0u64;
        for interval in &intervals {
            let tensor = &self.tensors[tensor_index[interval.tensor.as_str()]];
            let aliases = tensor.may_alias.iter().find(|candidate| {
                if let Some(other) = placements.iter().find(|p| p.tensor == **candidate) {
                    let other_tensor = &self.tensors[tensor_index[other.tensor.as_str()]];
                    other.bytes >= tensor.bytes && other.offset % tensor.alignment == 0 && other.start <= interval.start && interval.end <= other.end && other_tensor.may_alias.iter().any(|a| a == &tensor.id)
                } else { false }
            }).cloned();
            let (offset, reused_alias) = if let Some(alias) = aliases {
                (placements.iter().find(|p| p.tensor == alias).expect("validated alias placement").offset, Some(alias))
            } else {
                let mut candidates = vec![0u64];
                for p in &placements { candidates.push(p.offset.checked_add(p.bytes).ok_or("placement address overflow")?); }
                candidates.sort_unstable(); candidates.dedup();
                let mut selected = None;
                for candidate in candidates {
                    let aligned = align_up(candidate, tensor.alignment).ok_or_else(|| format!("offset overflow for tensor {}", tensor.id))?;
                    let finish = aligned.checked_add(tensor.bytes).ok_or_else(|| format!("allocation overflow for tensor {}", tensor.id))?;
                    let conflict = placements.iter().any(|p| aligned < p.offset.saturating_add(p.bytes) && p.offset < finish && interval.start <= p.end && p.start <= interval.end && interval.start != p.end);
                    if !conflict { selected = Some(aligned); break; }
                }
                let selected = selected.ok_or_else(|| format!("unable to place tensor {}", tensor.id))?;
                (selected, None)
            };
            let finish = offset.checked_add(tensor.bytes).ok_or_else(|| format!("allocation overflow for tensor {}", tensor.id))?;
            maximum = maximum.max(finish);
            if finish > self.capacity_bytes { causes.push(format!("tensor {} ends at byte {}, beyond capacity {}", tensor.id, finish, self.capacity_bytes)); }
            placements.push(BufferPlacement { tensor: tensor.id.clone(), offset, bytes: tensor.bytes, alignment: tensor.alignment, start: interval.start, end: interval.end, aliases: reused_alias });
        }
        let mut peak = 0u64;
        for point in 0..self.operations.len() {
            let mut live = 0u64;
            for p in &placements { if p.start <= point && point <= p.end && p.end != point { live = live.saturating_add(p.bytes); } }
            peak = peak.max(live);
        }
        let address_space = placements.iter().filter(|p| p.aliases.is_none()).map(|p| p.offset.saturating_add(p.bytes)).max().unwrap_or(0);
        let fragmentation = address_space.saturating_sub(peak);
        Ok(Plan { schema_version: 1, feasible: causes.is_empty(), capacity_bytes: self.capacity_bytes, peak_allocation_bytes: peak, fragmentation_bytes: fragmentation, intervals, placements, infeasibility_causes: causes })
    }
}

fn align_up(value: u64, alignment: u64) -> Option<u64> { value.checked_add(alignment - 1).map(|v| v & !(alignment - 1)) }

pub fn sweep(workload: &Workload, capacities: &[u64]) -> Result<Vec<Plan>, String> {
    if capacities.is_empty() { return Err("capacity sweep cannot be empty".into()); }
    capacities.iter().map(|capacity| { let mut copy = workload.clone(); copy.capacity_bytes = *capacity; copy.plan() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(capacity_bytes: u64) -> Workload {
        Workload { capacity_bytes, operations: vec![Operation { id: "a".into(), depends_on: vec![] }, Operation { id: "b".into(), depends_on: vec!["a".into()] }, Operation { id: "c".into(), depends_on: vec!["b".into()] }], tensors: vec![Tensor { id: "x".into(), bytes: 100, alignment: 64, produced_by: "a".into(), consumed_by: vec!["b".into()], persistent: false, may_alias: vec![] }, Tensor { id: "y".into(), bytes: 200, alignment: 128, produced_by: "b".into(), consumed_by: vec!["c".into()], persistent: false, may_alias: vec![] }] }
    }
    #[test]
    fn reuses_storage_after_lifetime_and_honors_alignment() { let plan = sample(1024).plan().unwrap(); assert!(plan.feasible); assert_eq!(plan.placements[0].offset, 0); assert_eq!(plan.placements[1].offset, 0); assert_eq!(plan.placements[1].offset % 128, 0); assert_eq!(plan.peak_allocation_bytes, 200); }
    #[test]
    fn rejects_capacity_and_output_is_deterministic() { let workload = sample(150); let a = workload.plan().unwrap(); let b = workload.plan().unwrap(); assert!(!a.feasible); assert!(!a.infeasibility_causes.is_empty()); assert_eq!(serde_json::to_string(&a).unwrap(), serde_json::to_string(&b).unwrap()); }
    #[test]
    fn rejects_dependency_cycles() { let mut workload = sample(1024); workload.operations[0].depends_on.push("c".into()); assert!(workload.plan().unwrap_err().contains("cycle")); }
}
