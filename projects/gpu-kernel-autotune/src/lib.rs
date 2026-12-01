use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub name: String,
    pub elements: u64,
    pub bytes_per_element: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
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
pub struct Search {
    pub block_sizes: Vec<u32>,
    pub shared_memory: Vec<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlanInput {
    pub workload: Workload,
    pub device: Device,
    pub search: Search,
    #[serde(default)]
    pub seed: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Candidate {
    pub block: [u32; 3],
    pub grid: [u64; 3],
    pub shared_memory: u32,
    pub resident_blocks_per_sm: u32,
    pub estimated_ms: f64,
    pub cost_kind: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rejection {
    pub block: [u32; 3],
    pub shared_memory: u32,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub candidates: Vec<Candidate>,
    pub rejected: Vec<Rejection>,
    pub examined: usize,
}

pub trait CostModel {
    fn estimate_ms(&self, w: &Workload, block_threads: u32, occupancy: u32) -> f64;
    fn kind(&self) -> &'static str;
}
pub struct SyntheticCost;
impl CostModel for SyntheticCost {
    fn estimate_ms(&self, w: &Workload, b: u32, o: u32) -> f64 {
        let waves = (w.elements as f64 / (b as f64 * (o.max(1) as f64))).ceil();
        waves * (w.bytes_per_element as f64 + 1.0) / 100_000.0
    }
    fn kind(&self) -> &'static str {
        "estimate"
    }
}

pub fn search(input: &PlanInput, model: &dyn CostModel) -> Plan {
    let mut candidates = Vec::new();
    let mut rejected = Vec::new();
    let mut examined = 0;
    for &threads in &input.search.block_sizes {
        for &smem in &input.search.shared_memory {
            examined += 1;
            let block = [threads, 1, 1];
            let reason = if threads == 0 {
                Some("block dimension is zero")
            } else if threads > input.device.max_threads_per_block
                || threads > input.device.max_block_dim[0]
            {
                Some("block exceeds device thread/dimension limit")
            } else if smem > input.device.shared_memory_per_block {
                Some("shared memory exceeds per-block limit")
            } else {
                None
            };
            if let Some(reason) = reason {
                rejected.push(Rejection {
                    block,
                    shared_memory: smem,
                    reason: reason.into(),
                });
                continue;
            }
            let grid_x = input.workload.elements.div_ceil(threads as u64);
            if grid_x > input.device.max_grid_dim[0] {
                rejected.push(Rejection {
                    block,
                    shared_memory: smem,
                    reason: "grid exceeds device limit".into(),
                });
                continue;
            }
            let by_threads = input.device.max_threads_per_sm / threads;
            let by_smem = input
                .device
                .shared_memory_per_sm
                .checked_div(smem)
                .unwrap_or(u32::MAX);
            let resident = by_threads.min(by_smem).min(input.device.max_blocks_per_sm);
            if resident == 0 {
                rejected.push(Rejection {
                    block,
                    shared_memory: smem,
                    reason: "no resident block fits SM resources".into(),
                });
                continue;
            }
            candidates.push(Candidate {
                block,
                grid: [grid_x, 1, 1],
                shared_memory: smem,
                resident_blocks_per_sm: resident,
                estimated_ms: model.estimate_ms(&input.workload, threads, resident),
                cost_kind: model.kind().into(),
            });
        }
    }
    candidates.sort_by(|a, b| {
        a.estimated_ms
            .total_cmp(&b.estimated_ms)
            .then(a.block.cmp(&b.block))
            .then(a.shared_memory.cmp(&b.shared_memory))
    });
    Plan {
        candidates,
        rejected,
        examined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prunes_and_ranks_deterministically() {
        let i = PlanInput {
            workload: Workload {
                name: "x".into(),
                elements: 4096,
                bytes_per_element: 4,
            },
            device: Device {
                name: "d".into(),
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
            search: Search {
                block_sizes: vec![32, 128, 512],
                shared_memory: vec![0, 2048],
            },
            seed: 7,
        };
        let p = search(&i, &SyntheticCost);
        assert_eq!(p.examined, 6);
        assert_eq!(p.rejected.len(), 5);
        assert_eq!(p.candidates, search(&i, &SyntheticCost).candidates);
        assert!(p
            .candidates
            .windows(2)
            .all(|w| w[0].estimated_ms <= w[1].estimated_ms));
    }
}
