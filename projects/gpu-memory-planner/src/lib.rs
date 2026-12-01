use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MIB: u128 = 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Precision { Fp32, Bf16, Fp16, Int8, Int4 }

impl Precision {
    fn bytes(self) -> u128 {
        match self { Self::Fp32 => 4, Self::Bf16 | Self::Fp16 => 2, Self::Int8 => 1, Self::Int4 => 1 }
    }
    fn bits(self) -> u128 { if matches!(self, Self::Int4) { 4 } else { self.bytes() * 8 } }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Model { pub parameters: u128, pub layers: u64, pub hidden_size: u64, pub kv_heads: u64, pub head_dim: u64 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device { pub name: String, pub memory_mib: u64 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub batch_size: u64,
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
    pub activation_factor: u64,
    pub utilization: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario { pub model: Model, pub precision: Precision, pub devices: Vec<Device>, pub workload: Workload }

#[derive(Debug, Clone, Serialize)]
pub struct DevicePlan {
    pub name: String,
    pub capacity_bytes: u128,
    pub usable_bytes: u128,
    pub model_bytes: u128,
    pub activation_bytes: u128,
    pub kv_bytes: u128,
    pub total_bytes: u128,
    pub kv_capacity_sequences: u128,
    pub fits: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic { pub device: String, pub overflow_bytes: u128, pub largest_contributor: String }

#[derive(Debug, Clone, Serialize)]
pub struct Plan { pub schema_version: u32, pub feasible: bool, pub model_bytes: u128, pub activation_bytes_per_device: u128, pub kv_bytes_per_sequence: u128, pub devices: Vec<DevicePlan>, pub diagnostic: Option<Diagnostic> }

fn mul(values: &[u128]) -> Result<u128, String> {
    values.iter().try_fold(1u128, |acc, n| acc.checked_mul(*n).ok_or_else(|| "memory accounting overflow".to_string()))
}

impl Scenario {
    pub fn validate(&self) -> Result<(), String> {
        if self.model.parameters == 0 || self.model.layers == 0 || self.model.hidden_size == 0 || self.model.kv_heads == 0 || self.model.head_dim == 0 { return Err("model dimensions and parameter count must be positive".into()); }
        if self.devices.is_empty() || self.devices.iter().any(|d| d.name.trim().is_empty() || d.memory_mib == 0) { return Err("at least one named device with positive memory is required".into()); }
        if self.devices.iter().map(|d| &d.name).collect::<std::collections::BTreeSet<_>>().len() != self.devices.len() { return Err("device names must be unique".into()); }
        let w = &self.workload;
        if w.batch_size == 0 || w.prompt_tokens == 0 || w.activation_factor == 0 { return Err("batch size, prompt tokens, and activation factor must be positive".into()); }
        if !w.utilization.is_finite() || !(0.0..=1.0).contains(&w.utilization) || w.utilization == 0.0 { return Err("utilization must be greater than zero and at most one".into()); }
        Ok(())
    }

    pub fn plan(&self) -> Result<Plan, String> {
        self.validate()?;
        let model_bytes = mul(&[self.model.parameters, self.precision.bits()])?.div_ceil(8);
        let device_count = self.devices.len() as u128;
        let model_shard = model_bytes.div_ceil(device_count);
        let activation = mul(&[self.workload.batch_size as u128, self.workload.prompt_tokens as u128, self.model.hidden_size as u128, self.model.layers as u128, self.workload.activation_factor as u128, self.precision.bytes()])?;
        let sequence_tokens = (self.workload.prompt_tokens as u128).checked_add(self.workload.generation_tokens as u128).ok_or("token count overflow")?;
        let kv_per_sequence = mul(&[2, self.model.layers as u128, self.model.kv_heads as u128, self.model.head_dim as u128, sequence_tokens, self.precision.bytes()])?;
        let kv_total = mul(&[kv_per_sequence, self.workload.batch_size as u128])?;
        let kv_shard = kv_total.div_ceil(device_count);
        let mut devices = Vec::with_capacity(self.devices.len());
        for device in &self.devices {
            let capacity = device.memory_mib as u128 * MIB;
            let usable = (capacity as f64 * self.workload.utilization).floor() as u128;
            let total = model_shard.checked_add(activation).and_then(|v| v.checked_add(kv_shard)).ok_or("memory accounting overflow")?;
            let remaining = usable.saturating_sub(model_shard.saturating_add(activation));
            let kv_capacity_sequences = remaining.saturating_mul(device_count).checked_div(kv_per_sequence).unwrap_or(0);
            devices.push(DevicePlan { name: device.name.clone(), capacity_bytes: capacity, usable_bytes: usable, model_bytes: model_shard, activation_bytes: activation, kv_bytes: kv_shard, total_bytes: total, kv_capacity_sequences, fits: total <= usable });
        }
        let limiting = devices.iter().enumerate().filter(|(_, d)| !d.fits).max_by_key(|(index, d)| (d.total_bytes.saturating_sub(d.usable_bytes), std::cmp::Reverse(*index))).map(|(_, d)| d);
        let diagnostic = limiting.map(|d| {
            let overflow = d.total_bytes - d.usable_bytes;
            let contributors = [("model_weights", d.model_bytes), ("activations", d.activation_bytes), ("kv_cache", d.kv_bytes)];
            let largest_contributor = contributors.into_iter().max_by_key(|(_, bytes)| *bytes).map(|(name, _)| name.to_string()).unwrap_or_default();
            Diagnostic { device: d.name.clone(), overflow_bytes: overflow, largest_contributor }
        });
        Ok(Plan { schema_version: 1, feasible: diagnostic.is_none(), model_bytes, activation_bytes_per_device: activation, kv_bytes_per_sequence: kv_per_sequence, devices, diagnostic })
    }

    pub fn sweep(&self, field: &str, values: &[u64]) -> Result<Vec<SweepResult>, String> {
        if values.is_empty() { return Err("sweep values cannot be empty".into()); }
        let mut results = Vec::with_capacity(values.len());
        for value in values {
            let mut scenario = self.clone();
            match field { "batch_size" => scenario.workload.batch_size = *value, "prompt_tokens" => scenario.workload.prompt_tokens = *value, "generation_tokens" => scenario.workload.generation_tokens = *value, _ => return Err(format!("unsupported sweep field: {field}")) }
            results.push(SweepResult { value: *value, plan: scenario.plan()? });
        }
        Ok(results)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SweepResult { pub value: u64, pub plan: Plan }

pub fn parse_sweep_values(input: &str) -> Result<Vec<u64>, String> {
    if input.contains(':') {
        let parts = input.split(':').collect::<Vec<_>>();
        if parts.len() != 3 { return Err("range must be start:step:end".into()); }
        let start: u64 = parts[0].parse().map_err(|_| "invalid range start")?;
        let step: u64 = parts[1].parse().map_err(|_| "invalid range step")?;
        let end: u64 = parts[2].parse().map_err(|_| "invalid range end")?;
        if step == 0 || start > end { return Err("range requires positive step and start <= end".into()); }
        let mut values = Vec::new(); let mut current = start;
        while current <= end { values.push(current); match current.checked_add(step) { Some(next) => current = next, None => break } }
        Ok(values)
    } else {
        input.split(',').map(|part| part.parse::<u64>().map_err(|_| "invalid sweep value".to_string())).collect()
    }
}

pub fn output_sweep(field: &str, results: &[SweepResult]) -> Result<serde_json::Value, String> {
    let mut out = BTreeMap::new();
    out.insert("schema_version", serde_json::json!(1));
    out.insert("sweep_field", serde_json::json!(field));
    out.insert("results", serde_json::to_value(results).map_err(|e| e.to_string())?);
    serde_json::to_value(out).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Scenario { Scenario { model: Model { parameters: 1_000_000, layers: 2, hidden_size: 128, kv_heads: 4, head_dim: 32 }, precision: Precision::Fp16, devices: vec![Device { name: "a".into(), memory_mib: 64 }, Device { name: "b".into(), memory_mib: 64 }], workload: Workload { batch_size: 1, prompt_tokens: 16, generation_tokens: 16, activation_factor: 2, utilization: 0.9 } } }
    #[test] fn accounting_and_boundary_are_consistent() { let mut s = sample(); let p = s.plan().unwrap(); assert_eq!(p.model_bytes, 2_000_000); assert_eq!(p.devices[0].model_bytes, 1_000_000); assert!(p.feasible); assert_eq!(p.devices[0].total_bytes, p.devices[1].total_bytes); s.devices.iter_mut().for_each(|d| d.memory_mib = 1); let p = s.plan().unwrap(); assert!(!p.feasible); assert_eq!(p.diagnostic.unwrap().device, "a"); }
    #[test] fn sweeps_are_ordered_and_repeatable() { let s = sample(); let values = parse_sweep_values("1:2:5").unwrap(); assert_eq!(values, vec![1,3,5]); let a = serde_json::to_string(&s.sweep("batch_size", &values).unwrap()).unwrap(); let b = serde_json::to_string(&s.sweep("batch_size", &values).unwrap()).unwrap(); assert_eq!(a,b); }
}
