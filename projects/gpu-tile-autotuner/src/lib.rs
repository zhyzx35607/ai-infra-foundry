use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    #[serde(default)]
    pub shared_memory_bytes_per_sm: Option<u64>,
    pub registers_per_sm: u64,
    pub max_threads_per_sm: u32,
    #[serde(default = "default_max_threads_per_block")]
    pub max_threads_per_block: u32,
    pub max_blocks_per_sm: u32,
    #[serde(default = "default_max_registers_per_thread")]
    pub max_registers_per_thread: u32,
    #[serde(default = "default_sm_count")]
    pub sm_count: u32,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Configuration {
    pub tile_m: u32,
    pub tile_n: u32,
    pub tile_k: u32,
    pub warps: u32,
    pub stages: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub shared_memory_bytes: u64,
    pub registers_per_thread: u64,
    pub resident_blocks_per_sm: u32,
    pub occupancy: f64,
    pub useful_flops: f64,
    pub padded_flops: f64,
    pub estimated_bytes: f64,
    pub effective_bytes_after_coalescing: f64,
    pub arithmetic_intensity_flops_per_byte: f64,
    pub tile_utilization: f64,
    pub coalescing_efficiency: f64,
    pub memory_bound_time_us: f64,
    pub compute_bound_time_us: f64,
    pub occupancy_efficiency: f64,
    pub pipeline_efficiency: f64,
    pub estimated_latency_us: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RankedCandidate {
    pub configuration: Configuration,
    pub metrics: Metrics,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Rejection {
    pub configuration: Configuration,
    pub reasons: Vec<String>,
    pub metrics: Option<Metrics>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchDiagnostics {
    pub total_combinations: u64,
    pub evaluated_candidates: usize,
    pub feasible_candidates: usize,
    pub pruned_candidates: usize,
    pub reported_candidates: usize,
    pub max_evaluations: usize,
    pub omitted_combinations: u64,
    pub top_k: usize,
    pub ranking_truncated: bool,
    pub truncated: bool,
    pub pruning_counts: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchReport {
    pub device: String,
    pub ranked_configurations: Vec<RankedCandidate>,
    pub rejections: Vec<Rejection>,
    pub diagnostics: SearchDiagnostics,
    pub cost_model_assumptions: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
struct WorkloadTotals {
    useful_flops: f64,
}

#[derive(Debug)]
struct Evaluation {
    metrics: Option<Metrics>,
    reasons: Vec<String>,
}

pub fn search(input: SearchInput) -> Result<SearchReport, String> {
    validate(&input)?;
    let workload_totals = workload_totals(&input.workload);
    let mut axes = [
        input.search.tile_m.clone(),
        input.search.tile_n.clone(),
        input.search.tile_k.clone(),
        input.search.warps.clone(),
        input.search.stages.clone(),
    ];
    for axis in &mut axes {
        axis.sort_unstable();
        axis.dedup();
    }
    let total_combinations = axes
        .iter()
        .try_fold(1_u64, |count, axis| count.checked_mul(axis.len() as u64))
        .ok_or("search-space size overflow")?;
    let max_evaluations = input.search.max_evaluations.min(MAX_CANDIDATES);
    let mut ranked = Vec::new();
    let mut rejections = Vec::new();
    let mut pruning_counts = BTreeMap::new();
    let mut evaluated = 0_usize;

    'search: for &tile_m in &axes[0] {
        for &tile_n in &axes[1] {
            for &tile_k in &axes[2] {
                for &warps in &axes[3] {
                    for &stages in &axes[4] {
                        if evaluated == max_evaluations {
                            break 'search;
                        }
                        evaluated += 1;
                        let configuration = Configuration {
                            tile_m,
                            tile_n,
                            tile_k,
                            warps,
                            stages,
                        };
                        let evaluation = evaluate(
                            &input.workload,
                            &input.device,
                            workload_totals,
                            &configuration,
                        );
                        if evaluation.reasons.is_empty() {
                            ranked.push(RankedCandidate {
                                configuration,
                                metrics: evaluation
                                    .metrics
                                    .expect("feasible candidates have metrics"),
                            });
                        } else {
                            for reason in &evaluation.reasons {
                                *pruning_counts.entry(reason.clone()).or_insert(0) += 1;
                            }
                            rejections.push(Rejection {
                                configuration,
                                reasons: evaluation.reasons,
                                metrics: evaluation.metrics,
                            });
                        }
                    }
                }
            }
        }
    }

    ranked.sort_by(|left, right| {
        left.metrics
            .estimated_latency_us
            .unwrap_or(f64::INFINITY)
            .total_cmp(&right.metrics.estimated_latency_us.unwrap_or(f64::INFINITY))
            .then_with(|| config_key(&left.configuration).cmp(&config_key(&right.configuration)))
    });
    rejections.sort_by(|left, right| {
        config_key(&left.configuration).cmp(&config_key(&right.configuration))
    });
    let feasible_candidates = ranked.len();
    let reported_candidates = feasible_candidates.min(input.search.top_k);
    let ranking_truncated = feasible_candidates > reported_candidates;
    ranked.truncate(input.search.top_k);
    let omitted_combinations = total_combinations.saturating_sub(evaluated as u64);
    let pruned_candidates = rejections.len();

    Ok(SearchReport {
        device: input.device.name,
        ranked_configurations: ranked,
        rejections,
        diagnostics: SearchDiagnostics {
            total_combinations,
            evaluated_candidates: evaluated,
            feasible_candidates,
            pruned_candidates,
            reported_candidates,
            max_evaluations,
            omitted_combinations,
            top_k: input.search.top_k,
            ranking_truncated,
            truncated: omitted_combinations > 0,
            pruning_counts,
        },
        cost_model_assumptions: vec![
            "The workload is a dense row-major M by N by K matrix multiplication".into(),
            "A tiles are reused across N tiles and B tiles across M tiles; C is written once".into(),
            "Memory coalescing estimates transaction utilization for contiguous K, N, and output rows".into(),
            "Latency is launch overhead plus the larger of memory and padded-compute time, adjusted for occupancy and pipeline stages".into(),
            "Register counts, pipeline benefit, and occupancy effects are analytical estimates without compiler allocation granularity or cache modeling".into(),
            "Missing per-SM shared-memory, max-threads-per-block, max-registers-per-thread, and SM-count fields use documented defaults".into(),
        ],
    })
}

fn config_key(configuration: &Configuration) -> (u32, u32, u32, u32, u32) {
    (
        configuration.tile_m,
        configuration.tile_n,
        configuration.tile_k,
        configuration.warps,
        configuration.stages,
    )
}

fn validate(input: &SearchInput) -> Result<(), String> {
    let workload = &input.workload;
    let device = &input.device;
    let search = &input.search;
    if [workload.m, workload.n, workload.k].contains(&0)
        || workload.element_bytes == 0
        || workload.flops_per_mac == 0
    {
        return Err("workload dimensions and element sizes must be positive".into());
    }
    if !workload.launch_overhead_us.is_finite() || workload.launch_overhead_us < 0.0 {
        return Err("launch_overhead_us must be finite and nonnegative".into());
    }
    if device.name.trim().is_empty() {
        return Err("device.name must not be empty".into());
    }
    if device.shared_memory_bytes_per_block == 0
        || device.shared_memory_bytes_per_sm == Some(0)
        || device.registers_per_sm == 0
        || device.max_threads_per_sm == 0
        || device.max_threads_per_block == 0
        || device.max_blocks_per_sm == 0
        || device.max_registers_per_thread == 0
        || device.sm_count == 0
        || device.warp_size == 0
        || device.memory_transaction_bytes == 0
        || !device.memory_bandwidth_gb_s.is_finite()
        || device.memory_bandwidth_gb_s <= 0.0
        || !device.compute_tflops.is_finite()
        || device.compute_tflops <= 0.0
    {
        return Err("device capacities and rates must be positive and finite".into());
    }
    if device.max_threads_per_sm < device.warp_size
        || device.max_threads_per_block < device.warp_size
    {
        return Err("device thread limits must accommodate at least one warp".into());
    }
    if search.max_evaluations == 0 || search.top_k == 0 {
        return Err("max_evaluations and top_k must be positive".into());
    }
    for axis in [
        &search.tile_m,
        &search.tile_n,
        &search.tile_k,
        &search.warps,
        &search.stages,
    ] {
        if axis.is_empty() || axis.len() > MAX_AXES || axis.contains(&0) {
            return Err("search axes must contain 1..=64 positive values".into());
        }
    }
    Ok(())
}

fn workload_totals(workload: &Workload) -> WorkloadTotals {
    let m = workload.m as f64;
    let n = workload.n as f64;
    let k = workload.k as f64;
    WorkloadTotals {
        useful_flops: 2.0 * m * n * k * f64::from(workload.flops_per_mac),
    }
}

fn evaluate(
    workload: &Workload,
    device: &Device,
    totals: WorkloadTotals,
    configuration: &Configuration,
) -> Evaluation {
    let mut reasons = Vec::new();
    let Some(threads_per_block) =
        u64::from(configuration.warps).checked_mul(u64::from(device.warp_size))
    else {
        return Evaluation {
            metrics: None,
            reasons: vec!["resource-size arithmetic overflow".into()],
        };
    };
    let resource_estimates = estimate_tile_resources(workload, configuration, threads_per_block);
    let Some((shared_memory_bytes, registers_per_thread, tile_utilization)) = resource_estimates
    else {
        return Evaluation {
            metrics: None,
            reasons: vec!["resource-size arithmetic overflow".into()],
        };
    };
    let registers_per_block = registers_per_thread.checked_mul(threads_per_block);
    if threads_per_block > u64::from(device.max_threads_per_block) {
        reasons.push(format!(
            "threads per block {threads_per_block} exceeds limit {}",
            device.max_threads_per_block
        ));
    }
    if threads_per_block > u64::from(device.max_threads_per_sm) {
        reasons.push(format!(
            "threads per block {threads_per_block} exceeds per-SM limit {}",
            device.max_threads_per_sm
        ));
    }
    if registers_per_thread > u64::from(device.max_registers_per_thread) {
        reasons.push(format!(
            "registers per thread {registers_per_thread} exceeds limit {}",
            device.max_registers_per_thread
        ));
    }
    if shared_memory_bytes > device.shared_memory_bytes_per_block {
        reasons.push(format!(
            "shared memory {shared_memory_bytes} B exceeds {} B per block",
            device.shared_memory_bytes_per_block
        ));
    }

    let shared_memory_per_sm = device.shared_memory_bytes_per_sm.unwrap_or_else(|| {
        device
            .shared_memory_bytes_per_block
            .saturating_mul(u64::from(device.max_blocks_per_sm))
    });
    let blocks_by_threads = u64::from(device.max_threads_per_sm) / threads_per_block;
    let blocks_by_registers = registers_per_block
        .map(|register_count| device.registers_per_sm / register_count.max(1))
        .unwrap_or(0);
    let blocks_by_shared_memory = shared_memory_per_sm
        .checked_div(shared_memory_bytes)
        .unwrap_or(u64::from(device.max_blocks_per_sm));
    let resident_blocks = blocks_by_threads
        .min(blocks_by_registers)
        .min(blocks_by_shared_memory)
        .min(u64::from(device.max_blocks_per_sm));
    if resident_blocks == 0 {
        reasons.push("resource limits do not permit one resident block per SM".into());
    }
    if registers_per_block.is_none() {
        reasons.push("register allocation size overflow".into());
    }

    let occupancy = (resident_blocks as f64 * threads_per_block as f64
        / f64::from(device.max_threads_per_sm))
    .clamp(0.0, 1.0);
    let (estimated_bytes, effective_bytes, coalescing_efficiency) =
        estimate_coalesced_bytes(workload, device, configuration);
    let padded_flops = estimate_padded_flops(workload, configuration);
    let arithmetic_intensity = totals.useful_flops / estimated_bytes;
    let memory_bound_time_us =
        finite_or_max(effective_bytes / (device.memory_bandwidth_gb_s * 1_000.0));
    let compute_bound_time_us = finite_or_max(padded_flops / (device.compute_tflops * 1_000_000.0));
    let grid_tiles = ceil_div_f64(workload.m as f64, f64::from(configuration.tile_m))
        * ceil_div_f64(workload.n as f64, f64::from(configuration.tile_n));
    let resident_grid_slots = f64::from(device.sm_count) * resident_blocks.max(1) as f64;
    let grid_occupancy = (grid_tiles / resident_grid_slots).min(1.0);
    let occupancy_efficiency = 0.35 + 0.65 * occupancy.min(grid_occupancy);
    let pipeline_efficiency = (1.0 + 0.12 * f64::from(configuration.stages - 1)).min(1.48);
    let pipeline_adjusted_memory_time = memory_bound_time_us / pipeline_efficiency;
    let estimated_latency_us = finite_or_max(
        workload.launch_overhead_us
            + pipeline_adjusted_memory_time.max(compute_bound_time_us) / occupancy_efficiency,
    );
    let metrics = Metrics {
        shared_memory_bytes,
        registers_per_thread,
        resident_blocks_per_sm: resident_blocks.min(u64::from(u32::MAX)) as u32,
        occupancy,
        useful_flops: totals.useful_flops,
        padded_flops,
        estimated_bytes,
        effective_bytes_after_coalescing: effective_bytes,
        arithmetic_intensity_flops_per_byte: arithmetic_intensity,
        tile_utilization,
        coalescing_efficiency,
        memory_bound_time_us,
        compute_bound_time_us,
        occupancy_efficiency,
        pipeline_efficiency,
        estimated_latency_us: reasons.is_empty().then_some(estimated_latency_us),
    };
    Evaluation {
        metrics: Some(metrics),
        reasons,
    }
}

fn estimate_tile_resources(
    workload: &Workload,
    configuration: &Configuration,
    threads_per_block: u64,
) -> Option<(u64, u64, f64)> {
    let padded_m = ceil_div_u64(workload.m, u64::from(configuration.tile_m))?
        .checked_mul(u64::from(configuration.tile_m))?;
    let padded_n = ceil_div_u64(workload.n, u64::from(configuration.tile_n))?
        .checked_mul(u64::from(configuration.tile_n))?;
    let padded_k = ceil_div_u64(workload.k, u64::from(configuration.tile_k))?
        .checked_mul(u64::from(configuration.tile_k))?;
    let tile_a = u64::from(configuration.tile_m).checked_mul(u64::from(configuration.tile_k))?;
    let tile_b = u64::from(configuration.tile_k).checked_mul(u64::from(configuration.tile_n))?;
    let shared_memory_bytes = tile_a
        .checked_add(tile_b)?
        .checked_mul(u64::from(workload.element_bytes))?
        .checked_mul(u64::from(configuration.stages))?;
    let accumulator_registers = ceil_div_u64(
        u64::from(configuration.tile_m).checked_mul(u64::from(configuration.tile_n))?,
        threads_per_block,
    )?;
    let staged_operand_bytes = tile_a
        .checked_add(tile_b)?
        .checked_mul(u64::from(workload.element_bytes))?
        .checked_mul(u64::from(configuration.stages))?;
    let staged_operand_registers =
        ceil_div_u64(staged_operand_bytes, threads_per_block.checked_mul(4)?)?;
    let registers_per_thread = 16_u64
        .checked_add(accumulator_registers)?
        .checked_add(staged_operand_registers)?
        .checked_add(u64::from(configuration.tile_k).div_ceil(32))?;
    let useful_operations = workload.m as f64 * workload.n as f64 * workload.k as f64;
    let padded_operations = padded_m as f64 * padded_n as f64 * padded_k as f64;
    Some((
        shared_memory_bytes,
        registers_per_thread,
        (useful_operations / padded_operations).clamp(0.0, 1.0),
    ))
}

fn estimate_coalesced_bytes(
    workload: &Workload,
    device: &Device,
    configuration: &Configuration,
) -> (f64, f64, f64) {
    let element_bytes = f64::from(workload.element_bytes);
    let efficiency_a = transaction_efficiency(
        configuration.tile_k,
        workload.element_bytes,
        device.warp_size,
        device.memory_transaction_bytes,
    );
    let efficiency_b = transaction_efficiency(
        configuration.tile_n,
        workload.element_bytes,
        device.warp_size,
        device.memory_transaction_bytes,
    );
    let efficiency_c = efficiency_b;
    let tiles_m = ceil_div_f64(workload.m as f64, f64::from(configuration.tile_m));
    let tiles_n = ceil_div_f64(workload.n as f64, f64::from(configuration.tile_n));
    let bytes_a = workload.m as f64 * workload.k as f64 * tiles_n * element_bytes;
    let bytes_b = workload.k as f64 * workload.n as f64 * tiles_m * element_bytes;
    let bytes_c = workload.m as f64 * workload.n as f64 * element_bytes;
    let estimated_bytes = bytes_a + bytes_b + bytes_c;
    let effective_bytes = bytes_a / efficiency_a + bytes_b / efficiency_b + bytes_c / efficiency_c;
    (
        estimated_bytes,
        finite_or_max(effective_bytes),
        estimated_bytes / effective_bytes,
    )
}

fn transaction_efficiency(
    tile_width: u32,
    element_bytes: u32,
    warp_size: u32,
    transaction_bytes: u32,
) -> f64 {
    let active_bytes = u64::from(tile_width.min(warp_size)) * u64::from(element_bytes);
    let transactions = ceil_div_u64(active_bytes, u64::from(transaction_bytes)).unwrap_or(1);
    let transferred_bytes = transactions.saturating_mul(u64::from(transaction_bytes));
    active_bytes as f64 / transferred_bytes.max(1) as f64
}

fn estimate_padded_flops(workload: &Workload, configuration: &Configuration) -> f64 {
    let padded_m = ceil_div_f64(workload.m as f64, f64::from(configuration.tile_m))
        * f64::from(configuration.tile_m);
    let padded_n = ceil_div_f64(workload.n as f64, f64::from(configuration.tile_n))
        * f64::from(configuration.tile_n);
    let padded_k = ceil_div_f64(workload.k as f64, f64::from(configuration.tile_k))
        * f64::from(configuration.tile_k);
    2.0 * padded_m * padded_n * padded_k * f64::from(workload.flops_per_mac)
}

fn ceil_div_f64(value: f64, divisor: f64) -> f64 {
    (value / divisor).ceil()
}

fn ceil_div_u64(value: u64, divisor: u64) -> Option<u64> {
    if divisor == 0 {
        return None;
    }
    Some(value.div_ceil(divisor))
}

fn finite_or_max(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        f64::MAX
    }
}

fn default_max_threads_per_block() -> u32 {
    1024
}

fn default_max_registers_per_thread() -> u32 {
    255
}

fn default_sm_count() -> u32 {
    1
}

pub fn parse_and_search(input: &str) -> Result<SearchReport, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} bytes"));
    }
    let parsed =
        serde_json::from_str(input).map_err(|error| format!("invalid input JSON: {error}"))?;
    search(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_input() -> SearchInput {
        serde_json::from_str(include_str!("../fixtures/synthetic.json")).unwrap()
    }

    #[test]
    fn rejects_over_budget_candidates_and_ranks_deterministically() {
        let input = fixture_input();
        let first = search(input.clone()).unwrap();
        let second = search(input).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert!(!first.ranked_configurations.is_empty());
        assert!(first.rejections.iter().any(|candidate| candidate
            .reasons
            .iter()
            .any(|reason| reason.contains("shared memory"))));
        assert_eq!(first.diagnostics.pruned_candidates, first.rejections.len());
        assert!(first.diagnostics.feasible_candidates >= first.diagnostics.reported_candidates);
    }

    #[test]
    fn canonicalizes_axes_and_reports_search_and_ranking_limits() {
        let mut input = fixture_input();
        input.search.tile_m = vec![16, 8, 16];
        input.search.tile_n = vec![8, 16];
        input.search.tile_k = vec![16];
        input.search.warps = vec![4, 2];
        input.search.stages = vec![1];
        input.search.max_evaluations = 3;
        input.search.top_k = 1;
        let report = search(input).unwrap();
        assert_eq!(report.diagnostics.total_combinations, 8);
        assert_eq!(report.diagnostics.evaluated_candidates, 3);
        assert_eq!(report.diagnostics.omitted_combinations, 5);
        assert!(report.diagnostics.truncated);
        assert!(report.diagnostics.ranking_truncated);
    }

    #[test]
    fn validates_bad_bounds_and_limits() {
        let mut input = fixture_input();
        input.device.max_threads_per_block = 64;
        assert!(search(input)
            .unwrap()
            .rejections
            .iter()
            .any(|candidate| candidate
                .reasons
                .iter()
                .any(|reason| reason.contains("threads per block"))));

        let mut invalid = fixture_input();
        invalid.search.tile_m.clear();
        assert!(search(invalid).unwrap_err().contains("search axes"));
    }

    #[test]
    fn prunes_register_and_per_sm_shared_memory_limits() {
        let mut input = fixture_input();
        input.search.tile_m = vec![16];
        input.search.tile_n = vec![16];
        input.search.tile_k = vec![16];
        input.search.warps = vec![4];
        input.search.stages = vec![2];
        input.device.max_registers_per_thread = 20;
        let register_limited = search(input.clone()).unwrap();
        assert!(register_limited.rejections[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("registers per thread")));

        input.device.max_registers_per_thread = 255;
        input.device.shared_memory_bytes_per_sm = Some(1_024);
        let shared_memory_limited = search(input).unwrap();
        assert!(shared_memory_limited.rejections[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("resident block")));
    }
}
