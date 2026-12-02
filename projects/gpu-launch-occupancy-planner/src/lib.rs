use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanInput {
    pub schema_version: u32,
    pub kernel: Kernel,
    pub device: Device,
    pub sweep: Sweep,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kernel {
    pub name: String,
    pub registers_per_thread: u64,
    pub shared_bytes_per_block: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub compute_units: u64,
    pub warp_width: u64,
    pub registers_per_compute_unit: u64,
    pub shared_bytes_per_compute_unit: u64,
    pub max_threads_per_block: u64,
    pub max_threads_per_compute_unit: u64,
    pub max_blocks_per_compute_unit: u64,
    pub max_shared_bytes_per_block: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sweep {
    pub block_sizes: Vec<u64>,
    pub grid_sizes: Vec<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub kernel: String,
    pub candidates: Vec<Candidate>,
    pub ranking: Vec<usize>,
    pub summary: Summary,
}

#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub block_size: u64,
    pub grid_size: u64,
    pub feasible: bool,
    pub resident_blocks_per_compute_unit: u64,
    pub active_warps_per_compute_unit: u64,
    pub occupancy: f64,
    pub utilization: Utilization,
    pub bottlenecks: Vec<String>,
    pub rejection_reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Utilization {
    pub registers: f64,
    pub shared_memory: f64,
    pub threads: f64,
    pub grid_coverage: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub candidate_count: usize,
    pub feasible_count: usize,
    pub best_candidate_index: Option<usize>,
    pub average_occupancy: f64,
    pub average_grid_coverage: f64,
}

#[derive(Debug, Serialize)]
pub struct InputError {
    pub error: String,
}

pub fn plan(input: PlanInput) -> Result<Report, String> {
    validate(&input)?;
    let mut candidates = Vec::new();
    for &block in &input.sweep.block_sizes {
        for &grid in &input.sweep.grid_sizes {
            candidates.push(evaluate(&input, block, grid));
        }
    }
    let mut ranking: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.feasible.then_some(i))
        .collect();
    ranking.sort_by(|&a, &b| {
        candidates[b]
            .occupancy
            .total_cmp(&candidates[a].occupancy)
            .then_with(|| {
                candidates[b]
                    .utilization
                    .grid_coverage
                    .total_cmp(&candidates[a].utilization.grid_coverage)
            })
            .then_with(|| candidates[a].block_size.cmp(&candidates[b].block_size))
            .then_with(|| candidates[a].grid_size.cmp(&candidates[b].grid_size))
    });
    let feasible: Vec<&Candidate> = candidates.iter().filter(|c| c.feasible).collect();
    let n = feasible.len() as f64;
    let summary = Summary {
        candidate_count: candidates.len(),
        feasible_count: feasible.len(),
        best_candidate_index: ranking.first().copied(),
        average_occupancy: if n == 0.0 {
            0.0
        } else {
            feasible.iter().map(|c| c.occupancy).sum::<f64>() / n
        },
        average_grid_coverage: if n == 0.0 {
            0.0
        } else {
            feasible
                .iter()
                .map(|c| c.utilization.grid_coverage)
                .sum::<f64>()
                / n
        },
    };
    Ok(Report {
        schema_version: 1,
        kernel: input.kernel.name,
        candidates,
        ranking,
        summary,
    })
}

fn validate(input: &PlanInput) -> Result<(), String> {
    if input.schema_version != 1 {
        return Err("schema_version must be 1".into());
    }
    if input.kernel.name.trim().is_empty() {
        return Err("kernel.name must not be empty".into());
    }
    let d = &input.device;
    if d.compute_units == 0
        || d.warp_width == 0
        || d.registers_per_compute_unit == 0
        || d.shared_bytes_per_compute_unit == 0
        || d.max_threads_per_block == 0
        || d.max_threads_per_compute_unit == 0
        || d.max_blocks_per_compute_unit == 0
        || d.max_shared_bytes_per_block == 0
    {
        return Err("all device limits must be positive".into());
    }
    if input.sweep.block_sizes.is_empty() || input.sweep.grid_sizes.is_empty() {
        return Err("block_sizes and grid_sizes must be non-empty".into());
    }
    if input.sweep.block_sizes.contains(&0) || input.sweep.grid_sizes.contains(&0) {
        return Err("block and grid sizes must be positive".into());
    }
    Ok(())
}

fn evaluate(input: &PlanInput, block: u64, grid: u64) -> Candidate {
    let d = &input.device;
    let k = &input.kernel;
    let warps = block.div_ceil(d.warp_width);
    let regs_per_block = block.saturating_mul(k.registers_per_thread);
    let mut reasons = Vec::new();
    if block > d.max_threads_per_block {
        reasons.push("block exceeds max_threads_per_block".into());
    }
    if k.shared_bytes_per_block > d.max_shared_bytes_per_block {
        reasons.push("shared memory exceeds max_shared_bytes_per_block".into());
    }
    if regs_per_block > d.registers_per_compute_unit {
        reasons.push("register demand for one block exceeds registers_per_compute_unit".into());
    }
    if k.shared_bytes_per_block > d.shared_bytes_per_compute_unit {
        reasons.push("shared memory for one block exceeds shared_bytes_per_compute_unit".into());
    }
    let by_registers = d
        .registers_per_compute_unit
        .checked_div(regs_per_block)
        .unwrap_or(d.max_blocks_per_compute_unit);
    let by_shared = d
        .shared_bytes_per_compute_unit
        .checked_div(k.shared_bytes_per_block)
        .unwrap_or(d.max_blocks_per_compute_unit);
    let by_threads = d.max_threads_per_compute_unit / block;
    let resident = by_registers
        .min(by_shared)
        .min(by_threads)
        .min(d.max_blocks_per_compute_unit);
    let feasible = reasons.is_empty() && resident > 0;
    let mut bottlenecks = Vec::new();
    if feasible {
        if by_registers == resident {
            bottlenecks.push("registers".into());
        }
        if by_shared == resident {
            bottlenecks.push("shared_memory".into());
        }
        if by_threads == resident {
            bottlenecks.push("threads".into());
        }
        if d.max_blocks_per_compute_unit == resident {
            bottlenecks.push("block_limit".into());
        }
    }
    if !feasible && resident == 0 {
        reasons.push("no resident block fits compute-unit limits".into());
    }
    let resident_warps = resident.saturating_mul(warps);
    let max_warps = d.max_threads_per_compute_unit.div_ceil(d.warp_width);
    let active_warps = if feasible {
        resident_warps.min(max_warps)
    } else {
        0
    };
    let occupancy = if feasible {
        active_warps as f64 / max_warps as f64
    } else {
        0.0
    };
    let register_util = if feasible {
        fraction(
            resident.saturating_mul(regs_per_block),
            d.registers_per_compute_unit,
        )
    } else {
        0.0
    };
    let shared_util = if feasible {
        fraction(
            resident.saturating_mul(k.shared_bytes_per_block),
            d.shared_bytes_per_compute_unit,
        )
    } else {
        0.0
    };
    let thread_util = if feasible {
        fraction(
            resident.saturating_mul(block),
            d.max_threads_per_compute_unit,
        )
    } else {
        0.0
    };
    let grid_coverage = fraction(grid, d.compute_units.saturating_mul(resident.max(1)));
    Candidate {
        block_size: block,
        grid_size: grid,
        feasible,
        resident_blocks_per_compute_unit: if feasible { resident } else { 0 },
        active_warps_per_compute_unit: active_warps,
        occupancy,
        utilization: Utilization {
            registers: register_util,
            shared_memory: shared_util,
            threads: thread_util,
            grid_coverage,
        },
        bottlenecks,
        rejection_reasons: reasons,
    }
}

fn fraction(used: u64, capacity: u64) -> f64 {
    (used as f64 / capacity as f64).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(registers: u64, shared: u64, blocks: Vec<u64>) -> PlanInput {
        PlanInput {
            schema_version: 1,
            kernel: Kernel {
                name: "test".into(),
                registers_per_thread: registers,
                shared_bytes_per_block: shared,
            },
            device: Device {
                compute_units: 4,
                warp_width: 32,
                registers_per_compute_unit: 65536,
                shared_bytes_per_compute_unit: 65536,
                max_threads_per_block: 1024,
                max_threads_per_compute_unit: 2048,
                max_blocks_per_compute_unit: 16,
                max_shared_bytes_per_block: 49152,
            },
            sweep: Sweep {
                block_sizes: blocks,
                grid_sizes: vec![4, 16],
            },
        }
    }

    #[test]
    fn identifies_register_shared_and_launch_bound_candidates() {
        let regs = plan(fixture(96, 0, vec![512])).unwrap();
        assert!(regs.candidates[0].bottlenecks.contains(&"registers".into()));
        let shared = plan(fixture(8, 49153, vec![128])).unwrap();
        assert_eq!(
            shared.candidates[0].rejection_reasons,
            vec!["shared memory exceeds max_shared_bytes_per_block"]
        );
        let launch = plan(fixture(8, 0, vec![2048])).unwrap();
        assert!(launch.candidates[0]
            .rejection_reasons
            .iter()
            .any(|r| r.contains("max_threads_per_block")));
    }

    #[test]
    fn ranking_is_deterministic_and_summary_matches() {
        let report = plan(fixture(16, 1024, vec![128, 256])).unwrap();
        assert_eq!(report.summary.feasible_count, 4);
        assert_eq!(report.candidates[report.ranking[0]].block_size, 256);
        assert_eq!(
            plan(fixture(16, 1024, vec![128, 256])).unwrap().ranking,
            report.ranking
        );
    }
}
