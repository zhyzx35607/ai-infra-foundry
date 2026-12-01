//! Offline, deterministic launch configuration planning. No timing estimate is
//! represented as a measurement; measured records are matched by exact launch.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const SCHEMA_VERSION: u32 = 1;
const MAX_CHOICES: usize = 256;
const MAX_TIMINGS: usize = 100_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub name: String,
    pub elements: u64,
    pub bytes_per_element: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub name: String,
    pub max_threads_per_block: u32,
    pub max_block_dim: [u32; 3],
    pub max_grid_dim: [u64; 3],
    pub shared_memory_per_block: u32,
    pub registers_per_sm: u32,
    pub shared_memory_per_sm: u32,
    pub max_threads_per_sm: u32,
    pub max_blocks_per_sm: u32,
    pub multiprocessors: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelResources {
    pub registers_per_thread: u32,
    pub static_shared_memory: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub block_sizes: Vec<u32>,
    pub shared_memory: Vec<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimingRecord {
    pub block: [u32; 3],
    pub shared_memory: u32,
    pub workload: String,
    pub latency_ms: f64,
    pub samples: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanInput {
    pub schema_version: u32,
    pub workload: Workload,
    pub device: Device,
    pub resources: KernelResources,
    pub search: Search,
    #[serde(default)]
    pub timings: Vec<TimingRecord>,
    #[serde(default)]
    pub seed: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub block: [u32; 3],
    pub grid: [u64; 3],
    pub shared_memory: u32,
    pub resident_blocks_per_sm: u32,
    pub occupancy: f64,
    pub register_headroom: u32,
    pub shared_memory_headroom: u32,
    pub latency_ms: f64,
    pub timing_source: String,
    pub pareto_optimal: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rejection {
    pub block: [u32; 3],
    pub shared_memory: u32,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub schema_version: u32,
    pub candidates: Vec<Candidate>,
    pub rejected: Vec<Rejection>,
    pub examined: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationError {
    UnsupportedVersion,
    EmptyOrOversizedSearch,
    TooManyTimings,
    InvalidLimit,
    InvalidTiming,
}
impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ValidationError {}

impl PlanInput {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(ValidationError::UnsupportedVersion);
        }
        if self.search.block_sizes.is_empty()
            || self.search.shared_memory.is_empty()
            || self.search.block_sizes.len() > MAX_CHOICES
            || self.search.shared_memory.len() > MAX_CHOICES
        {
            return Err(ValidationError::EmptyOrOversizedSearch);
        }
        if self.timings.len() > MAX_TIMINGS {
            return Err(ValidationError::TooManyTimings);
        }
        let d = &self.device;
        if d.max_threads_per_block == 0
            || d.max_blocks_per_sm == 0
            || d.max_threads_per_sm == 0
            || d.multiprocessors == 0
            || d.registers_per_sm == 0
            || d.shared_memory_per_sm == 0
            || d.max_block_dim.contains(&0)
            || d.max_grid_dim.contains(&0)
            || self.workload.elements == 0
            || self.workload.name.is_empty()
            || self.workload.name.len() > 128
            || self.device.name.len() > 128
        {
            return Err(ValidationError::InvalidLimit);
        }
        if self
            .search
            .block_sizes
            .len()
            .saturating_mul(self.search.shared_memory.len())
            > MAX_CHOICES * MAX_CHOICES
            || self.timings.iter().any(|t| {
                t.workload.is_empty()
                    || t.workload.len() > 128
                    || !t.latency_ms.is_finite()
                    || t.latency_ms <= 0.0
                    || t.samples == 0
            })
        {
            return Err(ValidationError::InvalidTiming);
        }
        Ok(())
    }
}

/// Search every requested block/shared-memory pair, rejecting it at the first
/// violated hardware constraint. Ranking is stable and Pareto ties are retained.
pub fn search(input: &PlanInput) -> Result<Plan, ValidationError> {
    input.validate()?;
    let (w, d, r) = (&input.workload, &input.device, &input.resources);
    let mut candidates = Vec::new();
    let mut rejected = Vec::new();
    let mut examined = 0;
    for &threads in &input.search.block_sizes {
        for &dynamic_smem in &input.search.shared_memory {
            examined += 1;
            let block = [threads, 1, 1];
            let total_smem = dynamic_smem.saturating_add(r.static_shared_memory);
            let why = if threads == 0 {
                Some("block dimension is zero".to_string())
            } else if threads > d.max_threads_per_block {
                Some("threads per block exceed device limit".to_string())
            } else if threads > d.max_block_dim[0] {
                Some("block x dimension exceeds device limit".to_string())
            } else if total_smem > d.shared_memory_per_block {
                Some("static plus dynamic shared memory exceeds per-block limit".to_string())
            } else if w.elements.div_ceil(u64::from(threads)) > d.max_grid_dim[0] {
                Some("grid x dimension exceeds device limit".to_string())
            } else if u64::from(r.registers_per_thread).saturating_mul(u64::from(threads))
                > u64::from(d.registers_per_sm)
            {
                Some("registers required by one block exceed per-SM register file".to_string())
            } else {
                None
            };
            if let Some(reason) = why {
                rejected.push(Rejection {
                    block,
                    shared_memory: dynamic_smem,
                    reason,
                });
                continue;
            }
            let reg_block = u64::from(r.registers_per_thread) * u64::from(threads);
            let by_regs = u64::from(d.registers_per_sm)
                .checked_div(reg_block)
                .unwrap_or(u64::from(u32::MAX))
                .min(u64::from(u32::MAX)) as u32;
            let by_smem = d
                .shared_memory_per_sm
                .checked_div(total_smem)
                .unwrap_or(u32::MAX);
            let resident = (d.max_threads_per_sm / threads)
                .min(by_regs)
                .min(by_smem)
                .min(d.max_blocks_per_sm);
            if resident == 0 {
                rejected.push(Rejection {
                    block,
                    shared_memory: dynamic_smem,
                    reason: "no resident block fits thread, register, or shared-memory SM limits"
                        .into(),
                });
                continue;
            }
            let measured = input
                .timings
                .iter()
                .filter(|t| {
                    t.workload == w.name && t.block == block && t.shared_memory == dynamic_smem
                })
                .min_by(|a, b| a.latency_ms.total_cmp(&b.latency_ms));
            let latency = measured.map(|t| t.latency_ms).unwrap_or_else(|| {
                let wave_count = (w.elements as f64
                    / (f64::from(threads) * f64::from(resident) * f64::from(d.multiprocessors)))
                .ceil();
                (wave_count * (f64::from(w.bytes_per_element) + 1.0) / 100_000.0)
                    .max(f64::MIN_POSITIVE)
            });
            candidates.push(Candidate {
                block,
                grid: [w.elements.div_ceil(u64::from(threads)), 1, 1],
                shared_memory: dynamic_smem,
                resident_blocks_per_sm: resident,
                occupancy: f64::from(resident * threads) / f64::from(d.max_threads_per_sm),
                register_headroom: d.registers_per_sm.saturating_sub(
                    (reg_block * u64::from(resident)).min(u64::from(u32::MAX)) as u32,
                ),
                shared_memory_headroom: d
                    .shared_memory_per_sm
                    .saturating_sub(total_smem.saturating_mul(resident)),
                latency_ms: latency,
                timing_source: if measured.is_some() {
                    "measured"
                } else {
                    "estimate"
                }
                .into(),
                pareto_optimal: false,
            });
        }
    }
    let mut pareto = BTreeSet::new();
    for i in 0..candidates.len() {
        let a = &candidates[i];
        let dominated = (0..candidates.len()).any(|j| {
            if i == j {
                return false;
            }
            let b = &candidates[j];
            let weak = b.latency_ms <= a.latency_ms
                && b.occupancy >= a.occupancy
                && b.register_headroom >= a.register_headroom
                && b.shared_memory_headroom >= a.shared_memory_headroom;
            let strict = b.latency_ms < a.latency_ms
                || b.occupancy > a.occupancy
                || b.register_headroom > a.register_headroom
                || b.shared_memory_headroom > a.shared_memory_headroom;
            weak && strict
        });
        if !dominated {
            pareto.insert(i);
        }
    }
    for i in &pareto {
        candidates[*i].pareto_optimal = true;
    }
    candidates.sort_by(|a, b| {
        b.pareto_optimal
            .cmp(&a.pareto_optimal)
            .then(a.latency_ms.total_cmp(&b.latency_ms))
            .then(b.occupancy.total_cmp(&a.occupancy))
            .then(a.block.cmp(&b.block))
            .then(a.shared_memory.cmp(&b.shared_memory))
    });
    rejected.sort_by(|a, b| {
        a.block
            .cmp(&b.block)
            .then(a.shared_memory.cmp(&b.shared_memory))
            .then(a.reason.cmp(&b.reason))
    });
    Ok(Plan {
        schema_version: SCHEMA_VERSION,
        candidates,
        rejected,
        examined,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> PlanInput {
        PlanInput {
            schema_version: 1,
            workload: Workload {
                name: "vec".into(),
                elements: 4096,
                bytes_per_element: 4,
            },
            device: Device {
                name: "sim".into(),
                max_threads_per_block: 256,
                max_block_dim: [256, 1, 1],
                max_grid_dim: [100, 1, 1],
                shared_memory_per_block: 1024,
                registers_per_sm: 65536,
                shared_memory_per_sm: 4096,
                max_threads_per_sm: 2048,
                max_blocks_per_sm: 16,
                multiprocessors: 8,
            },
            resources: KernelResources {
                registers_per_thread: 32,
                static_shared_memory: 0,
            },
            search: Search {
                block_sizes: vec![32, 128, 512],
                shared_memory: vec![0, 2048],
            },
            timings: vec![],
            seed: 1,
        }
    }
    #[test]
    fn prunes_ranks_and_marks_estimates_deterministically() {
        let i = input();
        let p = search(&i).unwrap();
        assert_eq!(p.examined, 6);
        assert_eq!(p.rejected.len(), 5);
        assert_eq!(p, search(&i).unwrap());
        assert!(p.candidates.iter().all(|c| c.timing_source == "estimate"));
        assert!(p.candidates.iter().any(|c| c.pareto_optimal));
    }
    #[test]
    fn register_bound_and_exact_measured_record_are_explained() {
        let mut i = input();
        i.resources.registers_per_thread = 2049;
        i.workload.elements = 64;
        i.search.block_sizes = vec![32];
        i.search.shared_memory = vec![0];
        i.timings = vec![TimingRecord {
            block: [32, 1, 1],
            shared_memory: 0,
            workload: "vec".into(),
            latency_ms: 0.25,
            samples: 3,
        }];
        let p = search(&i).unwrap();
        assert_eq!(
            p.rejected[0].reason,
            "registers required by one block exceed per-SM register file"
        );
        i.resources.registers_per_thread = 32;
        let p = search(&i).unwrap();
        assert_eq!(p.candidates[0].timing_source, "measured");
        assert_eq!(p.candidates[0].latency_ms, 0.25);
    }
}
