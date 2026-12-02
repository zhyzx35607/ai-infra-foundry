use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_RANKS: u32 = 1_000_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub tensors: Vec<TensorShard>,
    pub topology: Topology,
    pub cadence: Cadence,
    pub storage: Storage,
    pub memory: MemoryBudget,
    pub coding: Coding,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TensorShard {
    pub id: String,
    pub bytes: u64,
    pub ranks: Vec<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Topology {
    pub ranks: u32,
    pub objects_per_rank: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cadence {
    pub steps_between_checkpoints: u64,
    pub step_seconds: f64,
    pub max_recovery_seconds: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Storage {
    pub bytes_per_second: u64,
    pub max_checkpoint_bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryBudget {
    pub staging_bytes_per_rank: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Coding {
    Replication { copies: u32 },
    Erasure { data: u32, parity: u32 },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub feasible: bool,
    pub reasons: Vec<String>,
    pub layout: Vec<Object>,
    pub ranks: Vec<RankCost>,
    pub bytes_written: u64,
    pub estimated_seconds: f64,
    pub recovery_read_amplification: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Object {
    pub id: String,
    pub rank: u32,
    pub object: u32,
    pub bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RankCost {
    pub rank: u32,
    pub bytes: u64,
    pub peak_staging_bytes: u64,
    pub staging_batches: u64,
}

pub fn plan(input: &Input) -> Result<Plan, String> {
    validate(input)?;
    let ranks = input.topology.ranks;
    let mut loads = vec![0u64; ranks as usize];
    let mut layout = Vec::new();
    for shard in &input.tensors {
        for &rank in &shard.ranks {
            loads[rank as usize] = loads[rank as usize]
                .checked_add(shard.bytes)
                .ok_or("rank byte total overflow")?;
            layout.push(Object {
                id: shard.id.clone(),
                rank,
                object: (rank % input.topology.objects_per_rank),
                bytes: shard.bytes,
            });
        }
    }
    layout.sort_by(|a, b| (&a.id, a.rank).cmp(&(&b.id, b.rank)));
    let factor_num_den = match input.coding {
        Coding::Replication { copies } => (copies as u64, 1u64),
        Coding::Erasure { data, parity } => ((data + parity) as u64, data as u64),
    };
    let logical: u128 = loads.iter().map(|&v| v as u128).sum();
    let encoded = logical
        .checked_mul(factor_num_den.0 as u128)
        .ok_or("encoded size overflow")?
        / factor_num_den.1 as u128;
    let bytes_written = u64::try_from(encoded).map_err(|_| "encoded size exceeds u64")?;
    let mut reasons = Vec::new();
    if bytes_written > input.storage.max_checkpoint_bytes {
        reasons.push(format!(
            "encoded checkpoint size {bytes_written} exceeds storage limit {}",
            input.storage.max_checkpoint_bytes
        ));
    }
    let costs: Vec<RankCost> = loads
        .iter()
        .enumerate()
        .map(|(rank, &bytes)| {
            let budget = input.memory.staging_bytes_per_rank;
            let batches = if bytes == 0 {
                0
            } else {
                bytes.saturating_add(budget - 1) / budget
            };
            RankCost {
                rank: rank as u32,
                bytes,
                peak_staging_bytes: bytes.min(budget),
                staging_batches: batches,
            }
        })
        .collect();
    let duration = bytes_written as f64 / input.storage.bytes_per_second as f64;
    let interval = input.cadence.steps_between_checkpoints as f64 * input.cadence.step_seconds;
    if duration > input.cadence.max_recovery_seconds {
        reasons.push(format!(
            "estimated checkpoint write duration {duration:.6}s exceeds recovery limit {}s",
            input.cadence.max_recovery_seconds
        ));
    }
    if duration > interval {
        reasons.push(format!("estimated checkpoint write duration {duration:.6}s exceeds checkpoint interval {interval:.6}s"));
    }
    Ok(Plan {
        feasible: reasons.is_empty(),
        reasons,
        layout,
        ranks: costs,
        bytes_written,
        estimated_seconds: duration,
        recovery_read_amplification: factor_num_den.0 as f64 / factor_num_den.1 as f64,
    })
}

fn validate(i: &Input) -> Result<(), String> {
    if i.tensors.is_empty()
        || i.topology.ranks == 0
        || i.topology.ranks > MAX_RANKS
        || i.topology.objects_per_rank == 0
    {
        return Err(
            "tensors, ranks, and objects_per_rank must be nonzero and within bounds".into(),
        );
    }
    if i.cadence.steps_between_checkpoints == 0
        || !i.cadence.step_seconds.is_finite()
        || i.cadence.step_seconds <= 0.0
        || !i.cadence.max_recovery_seconds.is_finite()
        || i.cadence.max_recovery_seconds <= 0.0
        || i.storage.bytes_per_second == 0
        || i.storage.max_checkpoint_bytes == 0
        || i.memory.staging_bytes_per_rank == 0
    {
        return Err(
            "cadence, storage bandwidth, storage limit, and memory budget must be positive".into(),
        );
    }
    let mut ids = BTreeMap::new();
    for t in &i.tensors {
        if t.id.is_empty() || t.bytes == 0 || t.ranks.is_empty() {
            return Err("each tensor requires an id, positive bytes, and at least one rank".into());
        }
        if ids.insert(&t.id, ()).is_some() {
            return Err(format!("duplicate tensor id {}", t.id));
        }
        let mut seen = std::collections::BTreeSet::new();
        for &r in &t.ranks {
            if r >= i.topology.ranks || !seen.insert(r) {
                return Err(format!("tensor {} has invalid or duplicate rank {r}", t.id));
            }
        }
    }
    match i.coding {
        Coding::Replication { copies } if copies == 0 => {
            return Err("replication copies must be positive".into())
        }
        Coding::Erasure { data, parity }
            if data == 0 || parity == 0 || data.checked_add(parity).is_none() =>
        {
            return Err("erasure data and parity must be positive and bounded".into())
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Input {
        Input {
            tensors: vec![
                TensorShard {
                    id: "weights".into(),
                    bytes: 100,
                    ranks: vec![0, 1],
                },
                TensorShard {
                    id: "optimizer".into(),
                    bytes: 50,
                    ranks: vec![1],
                },
            ],
            topology: Topology {
                ranks: 2,
                objects_per_rank: 4,
            },
            cadence: Cadence {
                steps_between_checkpoints: 100,
                step_seconds: 1.0,
                max_recovery_seconds: 10.0,
            },
            storage: Storage {
                bytes_per_second: 100,
                max_checkpoint_bytes: 1000,
            },
            memory: MemoryBudget {
                staging_bytes_per_rank: 100,
            },
            coding: Coding::Replication { copies: 2 },
        }
    }
    #[test]
    fn deterministic_conserving_and_bounded() {
        let i = fixture();
        let a = plan(&i).unwrap();
        let b = plan(&i).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(a.ranks.iter().map(|r| r.bytes).sum::<u64>(), 250);
        assert!(a.ranks.iter().all(|r| r.peak_staging_bytes <= 100));
        assert_eq!(a.bytes_written, 500);
    }
    #[test]
    fn rejects_memory_and_storage_bound_violations() {
        let mut i = fixture();
        i.memory.staging_bytes_per_rank = 40;
        let p = plan(&i).unwrap();
        assert!(p.ranks.iter().all(|r| r.peak_staging_bytes <= 40));
        i.storage.max_checkpoint_bytes = 499;
        assert!(!plan(&i).unwrap().feasible);
    }
}
