use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Input {
    pub model: Model,
    pub workload: Workload,
    pub precision: Precision,
    pub topology: Topology,
    pub candidates: Vec<Parallelism>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Model {
    pub layers: u32,
    pub hidden_size: u64,
    pub attention_heads: u32,
    pub ffn_size: u64,
    pub vocab_size: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub batch_size: u64,
    pub sequence_length: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Precision {
    pub bytes_per_parameter: u8,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Topology {
    pub devices: Vec<Device>,
    pub interconnect: Interconnect,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device {
    pub name: String,
    pub memory_bytes: u64,
    pub compute_tflops: f64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Interconnect {
    pub bandwidth_bytes_per_second: f64,
    pub latency_seconds: f64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Parallelism {
    pub name: String,
    pub data_parallel: u32,
    pub tensor_parallel: u32,
    pub pipeline_parallel: u32,
    pub expert_parallel: u32,
    pub microbatches: u32,
}

impl Input {
    pub fn validate(&self) -> Result<(), String> {
        let m = &self.model;
        let w = &self.workload;
        let t = &self.topology;
        if m.layers == 0
            || m.hidden_size == 0
            || m.attention_heads == 0
            || m.ffn_size == 0
            || m.vocab_size == 0
            || w.batch_size == 0
            || w.sequence_length == 0
        {
            return Err("model and workload dimensions must be positive".into());
        }
        if !m.hidden_size.is_multiple_of(u64::from(m.attention_heads)) {
            return Err("hidden_size must be divisible by attention_heads".into());
        }
        if self.precision.bytes_per_parameter == 0
            || t.devices.is_empty()
            || t.interconnect.bandwidth_bytes_per_second <= 0.0
            || t.interconnect.latency_seconds < 0.0
        {
            return Err("precision, topology, and interconnect values must be positive".into());
        }
        if t.devices.iter().any(|d| {
            d.memory_bytes == 0 || !d.compute_tflops.is_finite() || d.compute_tflops <= 0.0
        }) {
            return Err("device memory and compute capacity must be positive and finite".into());
        }
        if self.candidates.is_empty() {
            return Err("at least one candidate is required".into());
        }
        for c in &self.candidates {
            if [
                c.data_parallel,
                c.tensor_parallel,
                c.pipeline_parallel,
                c.expert_parallel,
                c.microbatches,
            ]
            .contains(&0)
            {
                return Err(format!(
                    "candidate {} has a zero parallelism degree",
                    c.name
                ));
            }
            let ranks = u64::from(c.data_parallel)
                * u64::from(c.tensor_parallel)
                * u64::from(c.pipeline_parallel);
            if ranks > t.devices.len() as u64 {
                return Err(format!(
                    "candidate {} requires {ranks} ranks but topology has {}",
                    c.name,
                    t.devices.len()
                ));
            }
            if c.tensor_parallel > m.attention_heads {
                return Err(format!(
                    "candidate {} tensor parallel degree exceeds attention heads",
                    c.name
                ));
            }
            if c.pipeline_parallel > m.layers {
                return Err(format!(
                    "candidate {} pipeline stages exceed layers",
                    c.name
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RankResource {
    pub rank: usize,
    pub device: String,
    pub parameters_bytes: u64,
    pub activations_bytes: u64,
    pub optimizer_bytes: u64,
    pub peak_bytes: u64,
    pub memory_capacity_bytes: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ResultRow {
    pub name: String,
    pub feasible: bool,
    pub communication_bytes: u64,
    pub communication_cost_seconds: f64,
    pub compute_cost_seconds: f64,
    pub estimated_step_seconds: f64,
    pub peak_parameter_bytes_per_rank: u64,
    pub bottlenecks: Vec<String>,
    pub per_rank: Vec<RankResource>,
}
