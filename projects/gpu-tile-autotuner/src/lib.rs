use serde::{Deserialize, Serialize};

const MAX_AXES: usize = 64;
const MAX_CANDIDATES: usize = 100_000;
const MAX_INPUT_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchInput {
    pub workload: Workload,
    pub device: Device,
    pub search: SearchSpace,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub m: u64,
    pub n: u64,
    pub k: u64,
    pub element_bytes: u32,
    pub flops_per_mac: u32,
    pub launch_overhead_us: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub shared_memory_bytes_per_block: u64,
    pub registers_per_sm: u64,
    pub max_threads_per_sm: u32,
    pub max_blocks_per_sm: u32,
    pub memory_bandwidth_gb_s: f64,
    pub compute_tflops: f64,
    pub memory_transaction_bytes: u32,
    pub warp_size: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchSpace {
    pub tile_m: Vec<u32>,
    pub tile_n: Vec<u32>,
    pub tile_k: Vec<u32>,
    pub warps: Vec<u32>,
    pub stages: Vec<u32>,
    pub max_evaluations: usize,
    pub top_k: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Configuration {
    pub tile_m: u32,
    pub tile_n: u32,
    pub tile_k: u32,
    pub warps: u32,
    pub stages: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metrics {
    pub shared_memory_bytes: u64,
    pub registers_per_thread: u64,
    pub resident_blocks_per_sm: u32,
    pub occupancy: f64,
    pub arithmetic_intensity_flops_per_byte: f64,
    pub coalescing_efficiency: f64,
    pub estimated_latency_us: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedCandidate {
    pub configuration: Configuration,
    pub metrics: Metrics,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rejection {
    pub configuration: Configuration,
    pub reasons: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchDiagnostics {
    pub total_combinations: u64,
    pub evaluated_candidates: usize,
    pub pruned_candidates: usize,
    pub truncated: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchReport {
    pub device: String,
    pub ranked_configurations: Vec<RankedCandidate>,
    pub rejections: Vec<Rejection>,
    pub diagnostics: SearchDiagnostics,
}

pub fn search(input: SearchInput) -> Result<SearchReport, String> {
    validate(&input)?;
    let axes = [
        &input.search.tile_m,
        &input.search.tile_n,
        &input.search.tile_k,
        &input.search.warps,
        &input.search.stages,
    ];
    let total = axes
        .iter()
        .try_fold(1u64, |n, axis| n.checked_mul(axis.len() as u64))
        .ok_or("search-space size overflow")?;
    let limit = input.search.max_evaluations.min(MAX_CANDIDATES);
    let mut ranked = Vec::new();
    let mut rejections = Vec::new();
    let mut evaluated = 0usize;
    'search: for &tm in &input.search.tile_m {
        for &tn in &input.search.tile_n {
            for &tk in &input.search.tile_k {
                for &warps in &input.search.warps {
                    for &stages in &input.search.stages {
                        if evaluated >= limit {
                            break 'search;
                        }
                        evaluated += 1;
                        let config = Configuration {
                            tile_m: tm,
                            tile_n: tn,
                            tile_k: tk,
                            warps,
                            stages,
                        };
                        match evaluate(&input, &config) {
                            Ok(metrics) => ranked.push(RankedCandidate {
                                configuration: config,
                                metrics,
                            }),
                            Err(reasons) => rejections.push(Rejection {
                                configuration: config,
                                reasons,
                            }),
                        }
                    }
                }
            }
        }
    }
    ranked.sort_by(|a, b| {
        a.metrics
            .estimated_latency_us
            .total_cmp(&b.metrics.estimated_latency_us)
            .then_with(|| config_key(&a.configuration).cmp(&config_key(&b.configuration)))
    });
    ranked.truncate(input.search.top_k);
    let pruned_candidates = evaluated.saturating_sub(rejections.len());
    Ok(SearchReport {
        device: input.device.name,
        ranked_configurations: ranked,
        rejections,
        diagnostics: SearchDiagnostics {
            total_combinations: total,
            evaluated_candidates: evaluated,
            pruned_candidates,
            truncated: (evaluated as u64) < total,
        },
    })
}

fn config_key(c: &Configuration) -> (u32, u32, u32, u32, u32) {
    (c.tile_m, c.tile_n, c.tile_k, c.warps, c.stages)
}
fn validate(i: &SearchInput) -> Result<(), String> {
    let w = &i.workload;
    let d = &i.device;
    let s = &i.search;
    if [w.m, w.n, w.k].contains(&0) || w.element_bytes == 0 || w.flops_per_mac == 0 {
        return Err("workload dimensions and element sizes must be positive".into());
    }
    if !w.launch_overhead_us.is_finite() || w.launch_overhead_us < 0.0 {
        return Err("launch_overhead_us must be finite and nonnegative".into());
    }
    if d.shared_memory_bytes_per_block == 0
        || d.registers_per_sm == 0
        || d.max_threads_per_sm == 0
        || d.max_blocks_per_sm == 0
        || d.warp_size == 0
        || d.memory_transaction_bytes == 0
        || !d.memory_bandwidth_gb_s.is_finite()
        || d.memory_bandwidth_gb_s <= 0.0
        || !d.compute_tflops.is_finite()
        || d.compute_tflops <= 0.0
    {
        return Err("device capacities and rates must be positive and finite".into());
    }
    if s.max_evaluations == 0 || s.top_k == 0 {
        return Err("max_evaluations and top_k must be positive".into());
    }
    for axis in [&s.tile_m, &s.tile_n, &s.tile_k, &s.warps, &s.stages] {
        if axis.is_empty() || axis.len() > MAX_AXES || axis.contains(&0) {
            return Err("search axes must contain 1..=64 positive values".into());
        }
    }
    Ok(())
}
fn evaluate(i: &SearchInput, c: &Configuration) -> Result<Metrics, Vec<String>> {
    let w = &i.workload;
    let d = &i.device;
    let (Some(tile_elems), Some(tile_bytes)) = (
        (c.tile_m as u64).checked_mul(c.tile_n as u64),
        (c.tile_m as u64)
            .checked_mul(c.tile_k as u64)
            .and_then(|x| x.checked_add((c.tile_k as u64).checked_mul(c.tile_n as u64)?))
            .and_then(|x| x.checked_mul(w.element_bytes as u64))
            .and_then(|x| x.checked_mul(c.stages as u64)),
    ) else {
        return Err(vec!["resource-size arithmetic overflow".into()]);
    };
    let threads = (c.warps as u64).saturating_mul(d.warp_size as u64);
    let regs_thread = tile_elems
        .saturating_mul(2)
        .div_ceil(threads.max(1))
        .saturating_add(c.tile_k as u64);
    let regs_block = regs_thread.saturating_mul(threads);
    let mut reasons = Vec::new();
    if tile_bytes > d.shared_memory_bytes_per_block {
        reasons.push(format!(
            "shared memory {tile_bytes} B exceeds {} B per block",
            d.shared_memory_bytes_per_block
        ));
    }
    if threads > d.max_threads_per_sm as u64 {
        reasons.push(format!(
            "threads per block {threads} exceeds {}",
            d.max_threads_per_sm
        ));
    }
    if regs_block > d.registers_per_sm {
        reasons.push(format!(
            "registers per block {regs_block} exceeds {} per SM",
            d.registers_per_sm
        ));
    }
    let by_regs = d
        .registers_per_sm
        .checked_div(regs_block)
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
    let blocks = ((d.max_threads_per_sm as u64) / threads.max(1))
        .min(d.max_blocks_per_sm as u64)
        .min(by_regs as u64)
        .min((d.shared_memory_bytes_per_block / tile_bytes.max(1)).min(u32::MAX as u64))
        as u32;
    if blocks == 0 && reasons.is_empty() {
        reasons.push("configuration cannot maintain one resident block per SM".into());
    }
    if !reasons.is_empty() {
        return Err(reasons);
    }
    let occupancy =
        ((blocks as f64 * threads as f64) / (d.max_threads_per_sm as f64)).clamp(0.0, 1.0);
    let useful = (c.tile_m as f64 * c.tile_n as f64) / (tile_elems as f64);
    let row_bytes = c.tile_n as u64 * w.element_bytes as u64;
    let transactions =
        row_bytes.div_ceil(d.memory_transaction_bytes as u64) * d.memory_transaction_bytes as u64;
    let coalescing = (row_bytes as f64 / transactions.max(1) as f64).clamp(0.0, 1.0);
    let flops = 2.0 * w.m as f64 * w.n as f64 * w.k as f64 * w.flops_per_mac as f64;
    let bytes = (w.m as f64 * w.k as f64 + w.k as f64 * w.n as f64 + w.m as f64 * w.n as f64)
        * w.element_bytes as f64;
    let intensity = flops / bytes.max(1.0);
    let effective_bw = d.memory_bandwidth_gb_s * 1e3 * coalescing.max(0.05) * occupancy.max(0.05);
    let effective_compute = d.compute_tflops * 1e6 * occupancy.max(0.05) * useful.max(0.05);
    let latency =
        w.launch_overhead_us + (bytes / effective_bw).max(flops / effective_compute * 1_000_000.0);
    Ok(Metrics {
        shared_memory_bytes: tile_bytes,
        registers_per_thread: regs_thread,
        resident_blocks_per_sm: blocks,
        occupancy,
        arithmetic_intensity_flops_per_byte: intensity,
        coalescing_efficiency: coalescing,
        estimated_latency_us: latency,
    })
}
pub fn parse_and_search(input: &str) -> Result<SearchReport, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 1048576 bytes".into());
    }
    let parsed = serde_json::from_str(input).map_err(|e| format!("invalid input JSON: {e}"))?;
    search(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prunes_over_budget_and_orders_repeatably() {
        let input: SearchInput =
            serde_json::from_str(include_str!("../fixtures/matmul.json")).unwrap();
        let first = search(input.clone()).unwrap();
        let second = search(input).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert!(first.rejections.iter().any(|r| r
            .reasons
            .iter()
            .any(|reason| reason.contains("shared memory"))));
        assert!(!first.ranked_configurations.is_empty());
    }
}
