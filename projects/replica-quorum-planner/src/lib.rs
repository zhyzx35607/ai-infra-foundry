use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub mod sim;
pub use sim::simulate;

pub const MAX_REPLICAS: usize = 64;
pub const MAX_OPERATIONS: usize = 100_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Replica {
    pub id: String,
    pub latency_ms: u64,
    pub zone: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cluster {
    pub replicas: Vec<Replica>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub read_quorum: usize,
    pub write_quorum: usize,
    pub timeout_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    Read,
    Write,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Operation {
    pub kind: OperationKind,
    pub key: String,
    pub value_version: u64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FaultState {
    #[serde(default)]
    pub unavailable: BTreeSet<String>,
    #[serde(default)]
    pub partitions: Vec<BTreeSet<String>>,
    #[serde(default)]
    pub recover_at_ms: BTreeMap<String, u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Unavailable,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationResult {
    pub outcome: Outcome,
    pub latency_ms: u64,
    pub repair_replicas: usize,
    pub explanation: String,
}

impl Cluster {
    pub fn validate(&self) -> Result<(), String> {
        if self.replicas.is_empty() || self.replicas.len() > MAX_REPLICAS {
            return Err(format!("replica count must be 1..={MAX_REPLICAS}"));
        }
        let mut ids = BTreeSet::new();
        for r in &self.replicas {
            if r.id.is_empty() || !ids.insert(r.id.as_str()) {
                return Err("replica ids must be nonempty and unique".into());
            }
        }
        Ok(())
    }
}
impl Policy {
    pub fn validate(&self, n: usize) -> Result<(), String> {
        if self.read_quorum == 0
            || self.write_quorum == 0
            || self.read_quorum > n
            || self.write_quorum > n
        {
            return Err("quorums must be within 1..=replica count".into());
        }
        if self.timeout_ms == 0 {
            return Err("timeout must be positive".into());
        }
        Ok(())
    }
}
impl Operation {
    pub fn validate(&self) -> Result<(), String> {
        if self.key.is_empty() || self.key.len() > 256 {
            return Err("key must contain 1..=256 bytes".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyReport {
    pub policy: Policy,
    pub total_operations: usize,
    pub completed: usize,
    pub availability: f64,
    pub p50_ms: u64,
    pub p95_ms: u64,
    pub p99_ms: u64,
    pub repair_traffic: usize,
    pub explanation: String,
}
pub fn compare(
    cluster: &Cluster,
    policies: &[Policy],
    operations: &[Operation],
    fault: &FaultState,
) -> Result<Vec<PolicyReport>, String> {
    cluster.validate()?;
    if operations.len() > MAX_OPERATIONS {
        return Err(format!("operation count exceeds {MAX_OPERATIONS}"));
    }
    for op in operations {
        op.validate()?;
    }
    let mut reports = Vec::new();
    for policy in policies {
        let results = sim::simulate(cluster, policy, operations, fault)?;
        let mut latencies: Vec<u64> = results
            .iter()
            .filter(|r| matches!(r.outcome, Outcome::Completed))
            .map(|r| r.latency_ms)
            .collect();
        latencies.sort_unstable();
        let completed = latencies.len();
        let pct = |p: usize| {
            if completed == 0 {
                0
            } else {
                latencies[(completed * p)
                    .div_ceil(100)
                    .saturating_sub(1)
                    .min(completed - 1)]
            }
        };
        let repairs = results.iter().map(|r| r.repair_replicas).sum();
        let explanation = if policy.read_quorum + policy.write_quorum <= cluster.replicas.len() {
            "read and write quorums may not intersect"
        } else {
            "read/write quorum intersection is guaranteed"
        }
        .to_string();
        reports.push(PolicyReport {
            policy: policy.clone(),
            total_operations: operations.len(),
            completed,
            availability: if operations.is_empty() {
                1.0
            } else {
                completed as f64 / operations.len() as f64
            },
            p50_ms: pct(50),
            p95_ms: pct(95),
            p99_ms: pct(99),
            repair_traffic: repairs,
            explanation,
        });
    }
    Ok(reports)
}
