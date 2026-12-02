use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DType {
    F16,
    Bf16,
    F32,
}

impl DType {
    pub fn bytes(self) -> u64 {
        match self {
            Self::F16 | Self::Bf16 => 2,
            Self::F32 => 4,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub batch: u32,
    pub sequence: u32,
    pub heads: u32,
    pub head_dim: u32,
    pub dtype: DType,
    pub causal: bool,
}

impl Workload {
    pub fn validate(&self) -> Result<(), PlannerError> {
        if self.batch == 0 || self.sequence == 0 || self.heads == 0 || self.head_dim == 0 {
            return Err(PlannerError(
                "batch, sequence, heads, and head_dim must be positive".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hardware {
    pub sm_count: u32,
    pub shared_memory_per_sm: u64,
    pub registers_per_sm: u64,
    pub max_threads_per_sm: u32,
    pub max_shared_memory_per_block: u64,
    pub max_registers_per_thread: u32,
    pub warp_size: u32,
}

impl Default for Hardware {
    fn default() -> Self {
        Self {
            sm_count: 80,
            shared_memory_per_sm: 100 * 1024,
            registers_per_sm: 65_536,
            max_threads_per_sm: 2048,
            max_shared_memory_per_block: 96 * 1024,
            max_registers_per_thread: 255,
            warp_size: 32,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Tile {
    pub query: u32,
    pub key: u32,
    pub warps: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub tile: Tile,
    pub feasible: bool,
    pub rejection: Vec<String>,
    pub shared_memory_bytes: u64,
    pub registers_per_thread: u64,
    pub resident_blocks_per_sm: u32,
    pub occupancy: f64,
    pub padding_waste: f64,
    pub estimated_bytes: u64,
    pub grid_blocks: u64,
    pub score: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub workload: Workload,
    pub hardware: Hardware,
    pub candidates: Vec<Candidate>,
    pub selected: Option<Tile>,
}

#[derive(Debug, Clone)]
pub struct PlannerError(pub String);

impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlannerError {}

fn ceil_div(value: u64, divisor: u64) -> u64 {
    value / divisor + u64::from(!value.is_multiple_of(divisor))
}

pub fn enumerate(workload: &Workload, hardware: &Hardware) -> Result<Plan, PlannerError> {
    workload.validate()?;
    if hardware.sm_count == 0 || hardware.warp_size == 0 || hardware.max_threads_per_sm == 0 {
        return Err(PlannerError("hardware limits must be positive".into()));
    }
    let mut candidates = Vec::new();
    for query in [16, 32, 64, 128] {
        for key in [32, 64, 128, 256] {
            for warps in [4, 8] {
                candidates.push(evaluate(workload, hardware, Tile { query, key, warps }));
            }
        }
    }
    candidates.sort_by(|a, b| match (a.score, b.score) {
        (Some(left), Some(right)) => left
            .total_cmp(&right)
            .then_with(|| a.tile.query.cmp(&b.tile.query))
            .then_with(|| a.tile.key.cmp(&b.tile.key))
            .then_with(|| a.tile.warps.cmp(&b.tile.warps)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a
            .tile
            .query
            .cmp(&b.tile.query)
            .then_with(|| a.tile.key.cmp(&b.tile.key))
            .then_with(|| a.tile.warps.cmp(&b.tile.warps)),
    });
    let selected = candidates
        .iter()
        .find(|candidate| candidate.feasible)
        .map(|candidate| candidate.tile);
    Ok(Plan {
        workload: workload.clone(),
        hardware: hardware.clone(),
        candidates,
        selected,
    })
}

fn evaluate(workload: &Workload, hardware: &Hardware, tile: Tile) -> Candidate {
    let element_bytes = workload.dtype.bytes();
    let d = u64::from(workload.head_dim);
    let q = u64::from(tile.query);
    let k = u64::from(tile.key);
    let warps = u64::from(tile.warps);
    // Q, K, V staging plus FP32 score/accumulator scratch proxy.
    let shared = q
        .saturating_mul(d)
        .saturating_mul(element_bytes)
        .saturating_add(
            k.saturating_mul(d)
                .saturating_mul(element_bytes)
                .saturating_mul(2),
        )
        .saturating_add(q.saturating_mul(k).saturating_mul(4));
    // Per-thread live-value proxy, deliberately reported independently from actual compiler allocation.
    let threads = warps.saturating_mul(u64::from(hardware.warp_size));
    let registers = ceil_div(
        q.saturating_mul(d)
            .saturating_mul(2)
            .saturating_add(k.saturating_mul(2))
            .saturating_add(threads),
        threads.max(1),
    );
    let blocks_by_shared = hardware
        .shared_memory_per_sm
        .checked_div(shared)
        .unwrap_or(0);
    let blocks_by_registers = if registers == 0 {
        0
    } else {
        hardware.registers_per_sm / registers.saturating_mul(threads)
    };
    let blocks_by_threads = u64::from(hardware.max_threads_per_sm) / threads.max(1);
    let resident = blocks_by_shared
        .min(blocks_by_registers)
        .min(blocks_by_threads)
        .min(16) as u32;
    let mut rejection = Vec::new();
    if shared > hardware.max_shared_memory_per_block {
        rejection.push("shared memory per block exceeds hardware limit".into());
    }
    if registers > u64::from(hardware.max_registers_per_thread) {
        rejection.push("register proxy exceeds per-thread limit".into());
    }
    if resident == 0 {
        rejection.push("no block can reside on an SM under resource limits".into());
    }
    let seq = u64::from(workload.sequence);
    let q_blocks = ceil_div(seq, q);
    let k_blocks = ceil_div(seq, k);
    let grid = u64::from(workload.batch)
        .saturating_mul(u64::from(workload.heads))
        .saturating_mul(q_blocks);
    let useful = seq.saturating_mul(d);
    let padded = q_blocks.saturating_mul(q).saturating_mul(d);
    let padding_waste = if padded == 0 {
        0.0
    } else {
        1.0 - useful as f64 / padded as f64
    };
    let key_visits = if workload.causal {
        q_blocks.saturating_mul(k_blocks.saturating_add(1)) / 2
    } else {
        q_blocks.saturating_mul(k_blocks)
    };
    let pairs = key_visits.saturating_mul(q).saturating_mul(k);
    // Q/K/V reads plus output write, with a pairwise K/V reload estimate per query/key tile.
    let vectors = u64::from(workload.batch)
        .saturating_mul(u64::from(workload.heads))
        .saturating_mul(seq)
        .saturating_mul(d);
    let base_bytes = vectors.saturating_mul(element_bytes).saturating_mul(4);
    let traffic = base_bytes.saturating_add(
        pairs
            .saturating_mul(d)
            .saturating_mul(element_bytes)
            .saturating_mul(2)
            / k.max(1),
    );
    let occupancy = if hardware.max_threads_per_sm == 0 {
        0.0
    } else {
        (f64::from(resident) * threads as f64 / f64::from(hardware.max_threads_per_sm)).min(1.0)
    };
    let feasible = rejection.is_empty();
    let score = feasible.then(|| {
        // Lower estimated work and padding are preferred. Occupancy rewards concurrency without dominating traffic.
        let traffic_mib = traffic as f64 / (1024.0 * 1024.0);
        traffic_mib * (1.0 + padding_waste) / (0.25 + occupancy)
    });
    Candidate {
        tile,
        feasible,
        rejection,
        shared_memory_bytes: shared,
        registers_per_thread: registers,
        resident_blocks_per_sm: resident,
        occupancy,
        padding_waste,
        estimated_bytes: traffic,
        grid_blocks: grid,
        score,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workload(sequence: u32, causal: bool) -> Workload {
        Workload {
            batch: 2,
            sequence,
            heads: 8,
            head_dim: 64,
            dtype: DType::F16,
            causal,
        }
    }

    #[test]
    fn rejects_zero_dimensions_and_handles_causal_sweep_deterministically() {
        let mut invalid = workload(128, false);
        invalid.sequence = 0;
        assert!(enumerate(&invalid, &Hardware::default()).is_err());
        let first = enumerate(&workload(129, true), &Hardware::default()).unwrap();
        let second = enumerate(&workload(129, true), &Hardware::default()).unwrap();
        assert_eq!(first.selected, second.selected);
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert!(first.candidates.iter().any(|candidate| candidate.feasible));
        assert!(first
            .candidates
            .iter()
            .all(|candidate| candidate.grid_blocks > 0));
    }

    #[test]
    fn reports_oversized_tiles_and_resource_rejections() {
        let hardware = Hardware {
            max_shared_memory_per_block: 1,
            ..Hardware::default()
        };
        let plan = enumerate(&workload(512, false), &hardware).unwrap();
        assert!(plan.selected.is_none());
        assert!(plan
            .candidates
            .iter()
            .all(|candidate| !candidate.rejection.is_empty()));
        assert!(plan.candidates.iter().any(|candidate| candidate
            .rejection
            .iter()
            .any(|reason| reason.contains("shared memory"))));
    }
}
