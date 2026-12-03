use serde::{Deserialize, Serialize};

const TILE_M: [u32; 3] = [16, 32, 64];
const TILE_N: [u32; 3] = [32, 64, 128];
const WARPS: [u32; 2] = [4, 8];
const REGISTER_OVERHEAD: u128 = 16;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    F16,
    Bf16,
    F32,
}

impl DType {
    pub const fn bytes(self) -> u128 {
        match self {
            Self::F16 | Self::Bf16 => 2,
            Self::F32 => 4,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub id: String,
    pub batch: u32,
    pub sequence: u32,
    pub heads: u32,
    pub head_dim: u32,
    pub dtype: DType,
    pub causal: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Hardware {
    pub sm_count: u32,
    pub warp_width: u32,
    pub max_threads_per_block: u32,
    pub max_threads_per_sm: u32,
    pub max_blocks_per_sm: u32,
    pub max_shared_memory_per_block_bytes: u64,
    pub shared_memory_per_sm_bytes: u64,
    pub registers_per_sm: u64,
    pub max_registers_per_thread: u32,
    pub memory_bandwidth_bytes_per_s: u64,
    pub compute_flops_per_s: u64,
    pub launch_latency_ns: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlannerInput {
    pub schema_version: u32,
    pub workload: Workload,
    pub hardware: Hardware,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct TileConfig {
    pub tile_m: u32,
    pub tile_n: u32,
    pub warps: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Candidate {
    pub config: TileConfig,
    pub feasible: bool,
    pub rejection_reasons: Vec<String>,
    pub threads_per_block: u32,
    pub registers_per_thread_proxy: u64,
    pub registers_per_block_proxy: u128,
    pub shared_memory_per_block_bytes: u128,
    pub resident_blocks_per_sm: u32,
    pub theoretical_warp_occupancy: f64,
    pub grid_occupancy: f64,
    pub launch_ctas: u128,
    pub useful_pairs: u128,
    pub padded_pairs: u128,
    pub padding_waste_ratio: f64,
    pub useful_flops: u128,
    pub padded_flops: u128,
    pub estimated_memory_traffic_bytes: u128,
    pub global_scratch_bytes: u128,
    pub estimated_latency_ns: Option<u64>,
    pub score: Option<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Plan {
    pub workload_id: String,
    pub selected: Option<TileConfig>,
    pub candidates: Vec<Candidate>,
    pub assumptions: Vec<String>,
}

impl PlannerInput {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("schema_version must be 1".into());
        }
        if self.workload.id.trim().is_empty() {
            return Err("workload id must not be empty".into());
        }
        if self.workload.batch == 0
            || self.workload.sequence == 0
            || self.workload.heads == 0
            || self.workload.head_dim == 0
        {
            return Err("batch, sequence, heads, and head_dim must be positive".into());
        }
        let hw = &self.hardware;
        if hw.sm_count == 0
            || hw.warp_width == 0
            || hw.max_threads_per_block == 0
            || hw.max_threads_per_sm == 0
            || hw.max_blocks_per_sm == 0
            || hw.max_registers_per_thread == 0
            || hw.max_shared_memory_per_block_bytes == 0
            || hw.shared_memory_per_sm_bytes == 0
            || hw.registers_per_sm == 0
            || hw.memory_bandwidth_bytes_per_s == 0
            || hw.compute_flops_per_s == 0
        {
            return Err(
                "hardware resource limits, bandwidth, and throughput must be positive".into(),
            );
        }
        if hw.max_threads_per_block < hw.warp_width {
            return Err("max_threads_per_block must be at least one warp".into());
        }
        Ok(())
    }

    pub fn plan(&self) -> Result<Plan, String> {
        self.validate()?;
        let workload = &self.workload;
        let batch_heads = product(
            &[workload.batch as u128, workload.heads as u128],
            "batch-head count",
        )?;
        let sequence = workload.sequence as u128;
        let useful_pairs_per_head = if workload.causal {
            sequence
                .checked_mul(
                    sequence
                        .checked_add(1)
                        .ok_or("causal pair count overflow")?,
                )
                .ok_or("causal pair count overflow")?
                / 2
        } else {
            sequence
                .checked_mul(sequence)
                .ok_or("pair count overflow")?
        };
        let useful_pairs = batch_heads
            .checked_mul(useful_pairs_per_head)
            .ok_or("total pair count overflow")?;
        let dim_padded = (workload.head_dim as u64).next_power_of_two() as u128;
        let bytes = workload.dtype.bytes();
        let tensor_elements = product(
            &[
                workload.batch as u128,
                workload.heads as u128,
                sequence,
                workload.head_dim as u128,
            ],
            "tensor element count",
        )?;
        let q_and_output_bytes = tensor_elements
            .checked_mul(bytes)
            .and_then(|v| v.checked_mul(2))
            .ok_or("Q/output traffic overflow")?;

        let mut candidates = Vec::new();
        for tile_m in TILE_M {
            for tile_n in TILE_N {
                for warps in WARPS {
                    candidates.push(score_candidate(
                        TileConfig {
                            tile_m,
                            tile_n,
                            warps,
                        },
                        self,
                        batch_heads,
                        useful_pairs,
                        dim_padded,
                        q_and_output_bytes,
                    )?);
                }
            }
        }
        let selected = candidates
            .iter()
            .filter(|candidate| candidate.feasible)
            .min_by_key(|candidate| candidate.score)
            .map(|candidate| candidate.config);
        Ok(Plan {
            workload_id: workload.id.clone(),
            selected,
            candidates,
            assumptions: vec![
                "A fused online-softmax kernel is modeled; it needs no global scratch allocation.".into(),
                "Q and output are transferred once; K/V traffic counts their tile reloads across query CTAs.".into(),
                "Useful FLOPs count QK and probability-value multiply-adds; padded FLOPs use full launched tiles and the next power-of-two head dimension.".into(),
                "Shared memory stages one Q tile and one K/V tile; the register estimate is a transparent per-thread proxy.".into(),
                "Latency divides peak compute and bandwidth by estimated active warp and grid occupancy, then adds one launch; cache reuse and device-specific scheduling are omitted.".into(),
                "Tile candidates are fixed and ordered by tile_m, tile_n, then warps; score is estimated latency in nanoseconds with first-in-order tie breaking.".into(),
            ],
        })
    }
}

fn score_candidate(
    config: TileConfig,
    input: &PlannerInput,
    batch_heads: u128,
    useful_pairs: u128,
    dim_padded: u128,
    q_and_output_bytes: u128,
) -> Result<Candidate, String> {
    let workload = &input.workload;
    let hardware = &input.hardware;
    let threads = config
        .warps
        .checked_mul(hardware.warp_width)
        .ok_or("thread count overflow")?;
    let query_blocks = ceil_div(workload.sequence as u128, config.tile_m as u128);
    let key_blocks = ceil_div(workload.sequence as u128, config.tile_n as u128);
    let ctas_per_head = if workload.causal {
        let complete_query_blocks = query_blocks.saturating_sub(1);
        floor_sum(
            complete_query_blocks,
            config.tile_n as u128,
            config.tile_m as u128,
            config.tile_m as u128 + config.tile_n as u128 - 1,
        )
        .checked_add(key_blocks)
        .ok_or("causal CTA count overflow")?
    } else {
        query_blocks
            .checked_mul(key_blocks)
            .ok_or("CTA count overflow")?
    };
    let launch_ctas = batch_heads
        .checked_mul(ctas_per_head)
        .ok_or("total CTA count overflow")?;
    let padded_pairs = launch_ctas
        .checked_mul(config.tile_m as u128)
        .and_then(|v| v.checked_mul(config.tile_n as u128))
        .ok_or("padded pair count overflow")?;
    // `padded_pairs` already includes batch and head dimensions.
    let padded_flops = padded_pairs
        .checked_mul(dim_padded)
        .and_then(|v| v.checked_mul(4))
        .ok_or("padded FLOP estimate overflow")?;
    let useful_flops = useful_pairs
        .checked_mul(workload.head_dim as u128)
        .and_then(|v| v.checked_mul(4))
        .ok_or("useful FLOP estimate overflow")?;
    let shared_memory_per_block_bytes = (config.tile_m as u128)
        .checked_add(2 * config.tile_n as u128)
        .and_then(|v| v.checked_mul(dim_padded))
        .and_then(|v| v.checked_mul(workload.dtype.bytes()))
        .ok_or("shared-memory estimate overflow")?;

    let threads_u128 = threads as u128;
    let register_units = product(
        &[
            config.tile_m as u128,
            dim_padded
                .checked_add(config.tile_n as u128)
                .ok_or("register proxy overflow")?,
        ],
        "register proxy",
    )?;
    let registers_per_thread_proxy = ceil_div(register_units, threads_u128)
        .checked_add(REGISTER_OVERHEAD)
        .ok_or("register proxy overflow")?;
    let registers_per_block_proxy = registers_per_thread_proxy
        .checked_mul(threads_u128)
        .ok_or("register block estimate overflow")?;

    let mut rejection_reasons = Vec::new();
    if threads > hardware.max_threads_per_block {
        rejection_reasons.push(format!(
            "{threads} threads exceed block limit {}",
            hardware.max_threads_per_block
        ));
    }
    if shared_memory_per_block_bytes > hardware.max_shared_memory_per_block_bytes as u128 {
        rejection_reasons.push(format!(
            "shared memory {shared_memory_per_block_bytes} bytes exceeds block limit {}",
            hardware.max_shared_memory_per_block_bytes
        ));
    }
    if registers_per_thread_proxy > hardware.max_registers_per_thread as u128 {
        rejection_reasons.push(format!(
            "register proxy {registers_per_thread_proxy} per thread exceeds limit {}",
            hardware.max_registers_per_thread
        ));
    }
    if registers_per_block_proxy > hardware.registers_per_sm as u128 {
        rejection_reasons.push(format!(
            "register proxy {registers_per_block_proxy} per block exceeds per-SM limit {}",
            hardware.registers_per_sm
        ));
    }
    if shared_memory_per_block_bytes > hardware.shared_memory_per_sm_bytes as u128 {
        rejection_reasons.push(format!(
            "shared memory {shared_memory_per_block_bytes} bytes exceeds per-SM limit {}",
            hardware.shared_memory_per_sm_bytes
        ));
    }

    let mut resident_blocks = hardware.max_blocks_per_sm;
    resident_blocks = resident_blocks.min(hardware.max_threads_per_sm / threads.max(1));
    resident_blocks = resident_blocks.min(
        (hardware.shared_memory_per_sm_bytes as u128 / shared_memory_per_block_bytes)
            .min(u32::MAX as u128) as u32,
    );
    resident_blocks = resident_blocks.min(
        (hardware.registers_per_sm as u128 / registers_per_block_proxy).min(u32::MAX as u128)
            as u32,
    );
    if resident_blocks == 0 && rejection_reasons.is_empty() {
        rejection_reasons.push("resource limits permit zero resident blocks per SM".into());
    }
    let feasible = rejection_reasons.is_empty();
    let max_warps_per_sm = hardware.max_threads_per_sm / hardware.warp_width;
    let theoretical_warp_occupancy = if max_warps_per_sm == 0 {
        0.0
    } else {
        (resident_blocks as f64 * config.warps as f64 / max_warps_per_sm as f64).min(1.0)
    };
    let active_grid_capacity = (hardware.sm_count as u128)
        .checked_mul(resident_blocks as u128)
        .ok_or("grid capacity overflow")?;
    let grid_occupancy = if active_grid_capacity == 0 {
        0.0
    } else {
        (launch_ctas as f64 / active_grid_capacity as f64).min(1.0)
    };
    let padding_waste_ratio = if padded_pairs == 0 {
        0.0
    } else {
        (padded_pairs.saturating_sub(useful_pairs) as f64 / padded_pairs as f64).clamp(0.0, 1.0)
    };

    let kv_tile_tokens = if workload.causal {
        let complete_query_blocks = query_blocks.saturating_sub(1);
        let largest_complete_query_index = key_blocks
            .saturating_sub(1)
            .checked_mul(config.tile_n as u128)
            .ok_or("K/V traffic estimate overflow")?
            / config.tile_m as u128;
        let complete_unclipped = complete_query_blocks.min(largest_complete_query_index);
        let tiled_exposure = floor_sum(
            complete_unclipped,
            config.tile_n as u128,
            config.tile_m as u128,
            config.tile_m as u128 + config.tile_n as u128 - 1,
        )
        .checked_mul(config.tile_n as u128)
        .ok_or("K/V traffic estimate overflow")?;
        let clipped_count = complete_query_blocks - complete_unclipped;
        tiled_exposure
            .checked_add(
                clipped_count
                    .checked_mul(workload.sequence as u128)
                    .ok_or("K/V traffic estimate overflow")?,
            )
            .and_then(|v| v.checked_add(workload.sequence as u128))
            .ok_or("K/V traffic estimate overflow")?
    } else {
        query_blocks
            .checked_mul(workload.sequence as u128)
            .ok_or("K/V traffic estimate overflow")?
    };
    let kv_traffic = kv_tile_tokens
        .checked_mul(batch_heads)
        .and_then(|v| v.checked_mul(workload.head_dim as u128))
        .and_then(|v| v.checked_mul(workload.dtype.bytes()))
        .and_then(|v| v.checked_mul(2))
        .ok_or("K/V traffic estimate overflow")?;
    let estimated_memory_traffic_bytes = q_and_output_bytes
        .checked_add(kv_traffic)
        .ok_or("total memory traffic estimate overflow")?;

    let estimated_latency_ns = if feasible {
        let effective_parallelism = theoretical_warp_occupancy * grid_occupancy;
        let compute_ns = nanos(
            padded_flops,
            hardware.compute_flops_per_s,
            effective_parallelism,
        );
        let memory_ns = nanos(
            estimated_memory_traffic_bytes,
            hardware.memory_bandwidth_bytes_per_s,
            effective_parallelism,
        );
        Some(
            hardware
                .launch_latency_ns
                .saturating_add(compute_ns.max(memory_ns)),
        )
    } else {
        None
    };
    Ok(Candidate {
        config,
        feasible,
        rejection_reasons,
        threads_per_block: threads,
        registers_per_thread_proxy: registers_per_thread_proxy.min(u64::MAX as u128) as u64,
        registers_per_block_proxy,
        shared_memory_per_block_bytes,
        resident_blocks_per_sm: resident_blocks,
        theoretical_warp_occupancy,
        grid_occupancy,
        launch_ctas,
        useful_pairs,
        padded_pairs,
        padding_waste_ratio,
        useful_flops,
        padded_flops,
        estimated_memory_traffic_bytes,
        global_scratch_bytes: 0,
        estimated_latency_ns,
        score: estimated_latency_ns,
    })
}

fn product(values: &[u128], name: &str) -> Result<u128, String> {
    values.iter().try_fold(1_u128, |acc, value| {
        acc.checked_mul(*value)
            .ok_or_else(|| format!("{name} overflow"))
    })
}

fn ceil_div(value: u128, divisor: u128) -> u128 {
    value / divisor + if value.is_multiple_of(divisor) { 0 } else { 1 }
}

// Sum floor((a * i + b) / m) for i in [0, n) in logarithmic time.
fn floor_sum(mut n: u128, mut m: u128, mut a: u128, mut b: u128) -> u128 {
    let mut answer = 0_u128;
    loop {
        if a >= m {
            answer += (n.saturating_sub(1) * n / 2) * (a / m);
            a %= m;
        }
        if b >= m {
            answer += n * (b / m);
            b %= m;
        }
        let maximum = a * n + b;
        if maximum < m {
            return answer;
        }
        n = maximum / m;
        b = maximum % m;
        std::mem::swap(&mut m, &mut a);
    }
}

fn nanos(work: u128, rate: u64, parallelism: f64) -> u64 {
    if parallelism <= 0.0 || !parallelism.is_finite() {
        return u64::MAX;
    }
    let estimate = work as f64 * 1_000_000_000.0 / rate as f64 / parallelism;
    if !estimate.is_finite() || estimate >= u64::MAX as f64 {
        u64::MAX
    } else {
        estimate.ceil() as u64
    }
}
