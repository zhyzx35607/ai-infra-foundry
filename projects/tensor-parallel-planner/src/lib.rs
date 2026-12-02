use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub name: String,
    /// Transformer hidden width in elements.
    pub hidden_size: u64,
    /// Feed-forward expansion width in elements.
    pub intermediate_size: u64,
    /// Number of attention heads.
    pub attention_heads: u64,
    /// Microbatch size in tokens.
    pub batch_tokens: u64,
    /// Number of transformer layers represented by this layer profile.
    #[serde(default = "one")]
    pub layer_count: u64,
    /// Bytes per model parameter (commonly 2, 4, or 8).
    pub parameter_bytes: u8,
    /// Bytes per activation element.
    pub activation_bytes: u8,
    /// Fraction of parameters retained per rank for optional replication, in [0,1].
    #[serde(default)]
    pub replicated_parameter_fraction: f64,
}
fn one() -> u64 { 1 }

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Topology {
    /// Number of devices in one node.
    pub devices_per_node: u32,
    /// Number of nodes available.
    pub node_count: u32,
    /// Aggregate per-link bandwidth, bytes/second.
    pub intra_node_bandwidth_bytes_per_s: u64,
    /// Aggregate per-link bandwidth, bytes/second.
    pub inter_node_bandwidth_bytes_per_s: u64,
    /// Intra-node collective startup latency, nanoseconds.
    pub intra_node_latency_ns: u64,
    /// Inter-node collective startup latency, nanoseconds.
    pub inter_node_latency_ns: u64,
    /// Usable memory per device, bytes.
    pub memory_per_device_bytes: u64,
    /// Temporary workspace as a fraction of per-rank activation bytes.
    #[serde(default = "default_temp")]
    pub temporary_buffer_fraction: f64,
}
fn default_temp() -> f64 { 0.1 }

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub layer: Layer,
    pub topology: Topology,
    /// Candidate tensor parallel degrees to evaluate.
    pub candidate_degrees: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Candidate {
    pub degree: u32,
    pub nodes_used: u32,
    pub per_rank_parameters: u64,
    pub per_rank_weight_bytes: u64,
    pub per_rank_activation_bytes: u64,
    pub temporary_buffer_bytes: u64,
    pub total_memory_bytes: u64,
    pub memory_limit_bytes: u64,
    pub all_reduce_bytes_per_rank: u64,
    pub gather_bytes_per_rank: u64,
    pub collective_latency_ns: u64,
    pub communication_time_ns: u64,
    pub estimated_total_ns: u64,
    pub feasible: bool,
    pub rejection_reasons: Vec<String>,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Plan {
    pub layer: String,
    pub ranked_candidates: Vec<Candidate>,
    pub selected_degree: Option<u32>,
    pub assumptions: Vec<String>,
}

impl Request {
    pub fn validate(&self) -> Result<(), String> {
        let l = &self.layer;
        if l.name.trim().is_empty() { return Err("layer.name must not be empty".into()); }
        for (key, value) in [("hidden_size", l.hidden_size), ("intermediate_size", l.intermediate_size), ("attention_heads", l.attention_heads), ("batch_tokens", l.batch_tokens), ("layer_count", l.layer_count)] {
            if value == 0 { return Err(format!("layer.{key} must be positive")); }
        }
        if !l.hidden_size.is_multiple_of(l.attention_heads) { return Err("hidden_size must be divisible by attention_heads".into()); }
        if !matches!(l.parameter_bytes, 1 | 2 | 4 | 8) { return Err("parameter_bytes must be 1, 2, 4, or 8".into()); }
        if !matches!(l.activation_bytes, 1 | 2 | 4 | 8) { return Err("activation_bytes must be 1, 2, 4, or 8".into()); }
        if !l.replicated_parameter_fraction.is_finite() || !(0.0..=1.0).contains(&l.replicated_parameter_fraction) { return Err("replicated_parameter_fraction must be finite and in [0,1]".into()); }
        let t = &self.topology;
        if t.devices_per_node == 0 || t.node_count == 0 { return Err("topology devices_per_node and node_count must be positive".into()); }
        if t.intra_node_bandwidth_bytes_per_s == 0 || t.intra_node_latency_ns == 0 || t.memory_per_device_bytes == 0 { return Err("intra-node bandwidth, latency, and device memory must be positive".into()); }
        if t.node_count > 1 && (t.inter_node_bandwidth_bytes_per_s == 0 || t.inter_node_latency_ns == 0) { return Err("inter-node bandwidth and latency must be positive when node_count > 1".into()); }
        if !t.temporary_buffer_fraction.is_finite() || !(0.0..=4.0).contains(&t.temporary_buffer_fraction) { return Err("temporary_buffer_fraction must be finite and in [0,4]".into()); }
        let capacity = t.devices_per_node.checked_mul(t.node_count).ok_or("topology device count overflow")?;
        if self.candidate_degrees.is_empty() { return Err("candidate_degrees must not be empty".into()); }
        let mut seen = std::collections::BTreeSet::new();
        for &d in &self.candidate_degrees {
            if d == 0 || d > capacity { return Err(format!("candidate degree {d} is outside [1,{capacity}]")); }
            if !seen.insert(d) { return Err(format!("candidate degree {d} is duplicated")); }
        }
        Ok(())
    }

    pub fn plan(&self) -> Result<Plan, String> {
        self.validate()?;
        let l = &self.layer; let t = &self.topology;
        let params = l.hidden_size.checked_mul(l.hidden_size).and_then(|x| x.checked_mul(4))
            .and_then(|x| x.checked_add(l.hidden_size.checked_mul(l.intermediate_size)?.checked_mul(3)?))
            .and_then(|x| x.checked_mul(l.layer_count)).ok_or("parameter count overflow")?;
        let activations = l.batch_tokens.checked_mul(l.hidden_size).and_then(|x| x.checked_mul(l.activation_bytes as u64)).ok_or("activation size overflow")?;
        let mut ranked = Vec::new();
        for &degree in &self.candidate_degrees {
            let nodes_used = degree.div_ceil(t.devices_per_node);
            let per_rank_params = (params as f64 * (1.0 - l.replicated_parameter_fraction) / degree as f64
                + params as f64 * l.replicated_parameter_fraction).ceil();
            if !per_rank_params.is_finite() || per_rank_params > u64::MAX as f64 { return Err("per-rank parameter estimate overflow".into()); }
            let per_rank_parameters = per_rank_params as u64;
            let weight = per_rank_parameters.checked_mul(l.parameter_bytes as u64).ok_or("weight size overflow")?;
            let activation = activations.checked_mul(2).ok_or("activation size overflow")?; // input and output buffers
            let temporary = (activation as f64 * t.temporary_buffer_fraction).ceil() as u64;
            let total = weight.checked_add(activation).and_then(|x| x.checked_add(temporary)).ok_or("memory estimate overflow")?;
            let limit = t.memory_per_device_bytes;
            let mut reasons = Vec::new();
            if total > limit { reasons.push(format!("memory {total} bytes exceeds device limit {limit} bytes")); }
            if !l.attention_heads.is_multiple_of(degree as u64) { reasons.push(format!("degree {degree} does not evenly divide {} attention heads", l.attention_heads)); }
            let local_bytes = activation.checked_mul(2).ok_or("collective byte count overflow")?;
            let global_bytes = local_bytes.checked_mul((degree - 1) as u64).ok_or("collective byte count overflow")? / degree as u64;
            let all_reduce_bytes = global_bytes.checked_mul(2).ok_or("collective byte count overflow")?;
            let gather_bytes = activations.checked_mul((degree - 1) as u64).ok_or("collective byte count overflow")? / degree as u64;
            let crosses_nodes = nodes_used > 1;
            let bw = if crosses_nodes { t.inter_node_bandwidth_bytes_per_s } else { t.intra_node_bandwidth_bytes_per_s };
            let latency = if crosses_nodes { t.inter_node_latency_ns } else { t.intra_node_latency_ns };
            // Ring all-reduce: 2(P-1)/P payload; gather: (P-1)/P. Split estimated traffic over bottleneck link bandwidth.
            let wire_bytes = all_reduce_bytes.checked_add(gather_bytes).ok_or("communication byte count overflow")?;
            let communication_time = ((wire_bytes as f64 / bw as f64) * 1e9).ceil().min(u64::MAX as f64) as u64;
            let collective_latency = latency.saturating_mul(2); // one all-reduce and one gather startup
            let estimated_total = communication_time.saturating_add(collective_latency);
            ranked.push(Candidate { degree, nodes_used, per_rank_parameters, per_rank_weight_bytes: weight, per_rank_activation_bytes: activation, temporary_buffer_bytes: temporary, total_memory_bytes: total, memory_limit_bytes: limit, all_reduce_bytes_per_rank: all_reduce_bytes, gather_bytes_per_rank: gather_bytes, collective_latency_ns: collective_latency, communication_time_ns: communication_time, estimated_total_ns: estimated_total, feasible: reasons.is_empty(), rejection_reasons: reasons });
        }
        ranked.sort_by_key(|c| ( !c.feasible, c.estimated_total_ns, c.degree));
        let selected_degree = ranked.iter().find(|c| c.feasible).map(|c| c.degree);
        Ok(Plan { layer: l.name.clone(), ranked_candidates: ranked, selected_degree, assumptions: vec!["Dense transformer block parameter count is 4H² + 3HI per layer (attention projections, MLP projections, and biases/norms omitted).".into(), "Per-rank activation memory counts one input and one output tensor; temporary workspace is a configurable fraction of these bytes.".into(), "Ring all-reduce and gather payloads use 2(P-1)/P and (P-1)/P scaling; collective time uses the applicable single-link bottleneck bandwidth plus startup latency.".into(), "Cross-node collectives use inter-node rates for the whole collective; overlap, pipeline scheduling, cache reuse, and contention are not modeled.".into()] })
    }
}
