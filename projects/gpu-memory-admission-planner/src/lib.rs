use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema_version: u32,
    pub operation: Operation,
    pub devices: Vec<Device>,
    pub replicas: Vec<Replica>,
    #[serde(default)]
    pub capacity_sweep_bytes: Vec<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation { Plan, CapacitySweep }

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id: String,
    pub memory_bytes: u64,
    #[serde(default)]
    pub overhead_bytes: u64,
    #[serde(default)]
    pub safety_margin_bytes: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Replica {
    pub id: String,
    pub model: Model,
    pub concurrency: u64,
    pub max_sequence_length: u64,
    pub kv_block_tokens: u64,
    pub workspace_bytes: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub weights_bytes: u64,
    pub layers: u64,
    pub kv_heads: u64,
    pub head_dimension: u64,
    pub cache_precision: CachePrecision,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CachePrecision { Fp16, Bf16, Fp32, Int8 }

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Estimate {
    pub weights_bytes: u64,
    pub kv_cache_bytes: u64,
    pub workspace_bytes: u64,
    pub total_bytes: u64,
    pub rounded_sequence_tokens: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DevicePlan {
    pub device_id: String,
    pub memory_bytes: u64,
    pub overhead_bytes: u64,
    pub safety_margin_bytes: u64,
    pub usable_bytes: u64,
    pub allocated_bytes: u64,
    pub utilization: f64,
    pub placements: Vec<Placement>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Placement { pub replica_id: String, pub estimate: Estimate }

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Rejection { pub replica_id: String, pub reason: String, pub required_bytes: u64, pub largest_remaining_bytes: u64 }

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Plan { pub schema_version: u32, pub admitted: bool, pub devices: Vec<DevicePlan>, pub rejections: Vec<Rejection>, pub binding_resource: Option<String> }

impl Replica {
    pub fn estimate(&self) -> Result<Estimate, String> {
        if self.id.is_empty() { return Err("replica ID must not be empty".into()); }
        if self.concurrency == 0 { return Err(format!("replica {} concurrency must be positive", self.id)); }
        if self.kv_block_tokens == 0 { return Err(format!("replica {} KV block size must be positive", self.id)); }
        if self.model.weights_bytes == 0 || self.model.layers == 0 || self.model.kv_heads == 0 || self.model.head_dimension == 0 {
            return Err(format!("replica {} has unknown or unsupported model dimensions or weights", self.id));
        }
        if self.max_sequence_length == 0 { return Err(format!("replica {} sequence length must be positive", self.id)); }
        let blocks = self.max_sequence_length.checked_add(self.kv_block_tokens - 1).ok_or_else(|| format!("replica {} sequence rounding overflow", self.id))? / self.kv_block_tokens;
        let rounded = blocks.checked_mul(self.kv_block_tokens).ok_or_else(|| format!("replica {} sequence rounding overflow", self.id))?;
        let bytes_per_element = match self.model.cache_precision { CachePrecision::Fp16 | CachePrecision::Bf16 => 2, CachePrecision::Fp32 => 4, CachePrecision::Int8 => 1 };
        let kv = self.model.layers.checked_mul(2).and_then(|v| v.checked_mul(self.model.kv_heads)).and_then(|v| v.checked_mul(self.model.head_dimension)).and_then(|v| v.checked_mul(rounded)).and_then(|v| v.checked_mul(bytes_per_element)).and_then(|v| v.checked_mul(self.concurrency)).ok_or_else(|| format!("replica {} KV-cache estimate overflow", self.id))?;
        let total = self.model.weights_bytes.checked_add(kv).and_then(|v| v.checked_add(self.workspace_bytes)).ok_or_else(|| format!("replica {} total estimate overflow", self.id))?;
        Ok(Estimate { weights_bytes: self.model.weights_bytes, kv_cache_bytes: kv, workspace_bytes: self.workspace_bytes, total_bytes: total, rounded_sequence_tokens: rounded })
    }
}

impl Request {
    pub fn plan(&self) -> Result<Plan, String> {
        if self.schema_version != 1 { return Err(format!("unsupported schema_version {}", self.schema_version)); }
        if self.devices.is_empty() { return Err("at least one device is required".into()); }
        if self.replicas.is_empty() { return Err("at least one replica is required".into()); }
        let mut ids = BTreeSet::new();
        let mut devices = Vec::new();
        for d in &self.devices {
            if d.id.is_empty() || !ids.insert(d.id.as_str()) { return Err("device IDs must be nonempty and unique".into()); }
            let reserved = d.overhead_bytes.checked_add(d.safety_margin_bytes).ok_or_else(|| format!("device {} reserved memory overflow", d.id))?;
            if reserved > d.memory_bytes { return Err(format!("device {} overhead and safety margin exceed physical memory", d.id)); }
            devices.push(DevicePlan { device_id: d.id.clone(), memory_bytes: d.memory_bytes, overhead_bytes: d.overhead_bytes, safety_margin_bytes: d.safety_margin_bytes, usable_bytes: d.memory_bytes - reserved, allocated_bytes: 0, utilization: 0.0, placements: Vec::new() });
        }
        devices.sort_by(|a,b| a.device_id.cmp(&b.device_id));
        let mut replica_ids = BTreeSet::new();
        let mut replicas = self.replicas.iter().collect::<Vec<_>>();
        for r in &replicas { if r.id.is_empty() || !replica_ids.insert(r.id.as_str()) { return Err("replica IDs must be nonempty and unique".into()); } }
        replicas.sort_by(|a,b| b.estimate().map(|e| e.total_bytes).unwrap_or(u64::MAX).cmp(&a.estimate().map(|e| e.total_bytes).unwrap_or(u64::MAX)).then_with(|| a.id.cmp(&b.id)));
        let mut rejections = Vec::new();
        for replica in replicas {
            let estimate = replica.estimate()?;
            if let Some(device) = devices.iter_mut().find(|d| d.usable_bytes - d.allocated_bytes >= estimate.total_bytes) {
                device.allocated_bytes += estimate.total_bytes;
                device.placements.push(Placement { replica_id: replica.id.clone(), estimate });
            } else {
                let largest = devices.iter().map(|d| d.usable_bytes - d.allocated_bytes).max().unwrap_or(0);
                rejections.push(Rejection { replica_id: replica.id.clone(), reason: format!("requires {} bytes including weights, KV cache, and workspace, but largest remaining device capacity is {} bytes", estimate.total_bytes, largest), required_bytes: estimate.total_bytes, largest_remaining_bytes: largest });
            }
        }
        for d in &mut devices { d.utilization = if d.usable_bytes == 0 { 0.0 } else { d.allocated_bytes as f64 / d.usable_bytes as f64 }; }
        let binding_resource = devices.iter().max_by_key(|d| d.allocated_bytes).map(|d| format!("device_memory:{}", d.device_id));
        Ok(Plan { schema_version: 1, admitted: rejections.is_empty(), devices, rejections, binding_resource })
    }
}

pub fn capacity_sweep(request: &Request) -> Result<Vec<(u64, Plan)>, String> {
    if request.capacity_sweep_bytes.is_empty() { return Err("capacity_sweep_bytes must not be empty".into()); }
    let mut capacities = request.capacity_sweep_bytes.clone();
    capacities.sort_unstable(); capacities.dedup();
    capacities.into_iter().map(|capacity| {
        let mut scenario = request.clone();
        scenario.operation = Operation::Plan;
        scenario.capacity_sweep_bytes.clear();
        if scenario.devices.len() != 1 { return Err("capacity sweep requires exactly one device".into()); }
        scenario.devices[0].memory_bytes = capacity;
        scenario.plan().map(|plan| (capacity, plan))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Request { Request { schema_version: 1, operation: Operation::Plan, devices: vec![Device { id:"gpu0".into(), memory_bytes: 1_000_000, overhead_bytes: 10, safety_margin_bytes: 20 }], replicas: vec![Replica { id:"r0".into(), model:Model { weights_bytes:100, layers:2, kv_heads:2, head_dimension:4, cache_precision:CachePrecision::Fp16 }, concurrency:2, max_sequence_length:65, kv_block_tokens:64, workspace_bytes:5 }], capacity_sweep_bytes:vec![] } }
    #[test] fn estimates_block_rounded_cache_and_admits_deterministically() { let req=sample(); let estimate=req.replicas[0].estimate().unwrap(); assert_eq!(estimate.rounded_sequence_tokens,128); assert_eq!(estimate.kv_cache_bytes,16384); assert_eq!(req.plan().unwrap(),req.plan().unwrap()); assert!(req.plan().unwrap().admitted); }
    #[test] fn explains_rejection_and_sweep_boundaries() { let mut req=sample(); req.devices[0].memory_bytes=1000; let plan=req.plan().unwrap(); assert!(!plan.admitted); assert!(plan.rejections[0].reason.contains("largest remaining device capacity")); req.capacity_sweep_bytes=vec![9000, 10000]; assert_eq!(capacity_sweep(&req).unwrap().len(),2); }
    #[test] fn catches_estimate_overflow_and_unknown_schema() { let mut req=sample(); req.replicas[0].concurrency=u64::MAX; assert!(req.replicas[0].estimate().unwrap_err().contains("overflow")); req.schema_version=2; assert!(req.plan().unwrap_err().contains("unsupported schema_version")); }
}
