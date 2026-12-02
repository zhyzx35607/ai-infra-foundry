use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

const VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Topology {
    pub sockets: Vec<Socket>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Socket {
    pub id: u32,
    pub nodes: Vec<Node>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Node {
    pub id: u32,
    #[serde(default)]
    pub reserved_cores: Vec<u32>,
    pub cores: Vec<Core>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Core {
    pub id: u32,
    pub threads: Vec<u32>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Worker {
    pub id: String,
    #[serde(default = "one")]
    pub weight: u64,
    #[serde(default)]
    pub memory_bytes: u64,
    #[serde(default)]
    pub preferred_node: Option<u32>,
    #[serde(default)]
    pub allowed_cpus: Option<Vec<u32>>,
}
const fn one() -> u64 {
    1
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Compact,
    Spread,
    LocalityWeighted,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Input {
    pub schema_version: u32,
    pub topology: Topology,
    pub workers: Vec<Worker>,
    pub strategy: Strategy,
    #[serde(default = "one")]
    pub remote_memory_penalty: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Assignment {
    pub worker_id: String,
    pub cpu: u32,
    pub socket: u32,
    pub node: u32,
    pub core: u32,
    pub sibling_index: usize,
    pub load: u64,
    pub remote_memory_bytes: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct CostBreakdown {
    pub remote_memory_bytes: u64,
    pub remote_memory_cost: u64,
    pub sibling_contention_cost: u64,
    pub reserved_core_violations: u64,
    pub total: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub schema_version: u32,
    pub strategy: Strategy,
    pub assignments: Vec<Assignment>,
    pub costs: CostBreakdown,
    pub unsatisfied_constraints: Vec<String>,
}
#[derive(Debug)]
pub enum PlannerError {
    Invalid(String),
    Overflow,
}
impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid input: {s}"),
            Self::Overflow => f.write_str("planner arithmetic overflow"),
        }
    }
}
impl std::error::Error for PlannerError {}
fn add(a: u64, b: u64) -> Result<u64, PlannerError> {
    a.checked_add(b).ok_or(PlannerError::Overflow)
}

/// Places workers deterministically on the described hardware topology.
///
/// # Errors
/// Returns an error for invalid topology, constraints, or arithmetic overflow.
#[allow(clippy::too_many_lines)]
pub fn plan(input: &Input) -> Result<Plan, PlannerError> {
    if input.schema_version != VERSION {
        return Err(PlannerError::Invalid("unsupported schema_version".into()));
    }
    let mut cpus = Vec::new();
    let mut nodes = BTreeSet::new();
    let mut socket_ids = BTreeSet::new();
    let mut core_ids = BTreeSet::new();
    let mut node_cpus = BTreeMap::new();
    let mut reserved = BTreeSet::new();
    for s in &input.topology.sockets {
        if !socket_ids.insert(s.id) {
            return Err(PlannerError::Invalid("duplicate socket id".into()));
        }
        for n in &s.nodes {
            if !nodes.insert(n.id) {
                return Err(PlannerError::Invalid("duplicate node id".into()));
            }
            let mut local = BTreeSet::new();
            for c in &n.cores {
                if !core_ids.insert((s.id, n.id, c.id)) {
                    return Err(PlannerError::Invalid("duplicate core id".into()));
                }
                if c.threads.is_empty() {
                    return Err(PlannerError::Invalid("core has no sibling threads".into()));
                }
                for (i, &cpu) in c.threads.iter().enumerate() {
                    if !local.insert(cpu) {
                        return Err(PlannerError::Invalid("CPU repeated within node".into()));
                    }
                    cpus.push((cpu, s.id, n.id, c.id, i, c.threads.len() > 1));
                }
            }
            for &r in &n.reserved_cores {
                if !n.cores.iter().any(|c| c.id == r) {
                    return Err(PlannerError::Invalid(
                        "reserved core does not exist in node".into(),
                    ));
                }
                reserved.insert((n.id, r));
            }
            node_cpus.insert(n.id, local);
        }
    }
    if cpus.iter().map(|x| x.0).collect::<BTreeSet<_>>().len() != cpus.len() {
        return Err(PlannerError::Invalid("CPU appears more than once".into()));
    }
    let cpu_ids: BTreeSet<_> = cpus.iter().map(|x| x.0).collect();
    let mut ids = BTreeSet::new();
    for w in &input.workers {
        if w.id.is_empty() || !ids.insert(&w.id) {
            return Err(PlannerError::Invalid(
                "worker ids must be nonempty and unique".into(),
            ));
        }
        if w.weight == 0 {
            return Err(PlannerError::Invalid(format!(
                "worker {} weight must be positive",
                w.id
            )));
        }
        if w.preferred_node.is_some_and(|n| !nodes.contains(&n)) {
            return Err(PlannerError::Invalid(format!(
                "worker {} references unknown node",
                w.id
            )));
        }
        if w.allowed_cpus
            .as_ref()
            .is_some_and(|a| a.iter().any(|c| !cpu_ids.contains(c)))
        {
            return Err(PlannerError::Invalid(format!(
                "worker {} allows unknown CPU",
                w.id
            )));
        }
    }
    let mut workers: Vec<_> = input.workers.iter().collect();
    workers.sort_by(|a, b| b.weight.cmp(&a.weight).then(a.id.cmp(&b.id)));
    let mut used: BTreeMap<u32, u64> = BTreeMap::new();
    let mut core_load: BTreeMap<(u32, u32), u64> = BTreeMap::new();
    let mut core_workers: BTreeMap<(u32, u32), u64> = BTreeMap::new();
    let mut assignments = Vec::new();
    let mut unsatisfied = Vec::new();
    let mut remote = 0;
    for w in workers {
        let candidates: Vec<_> = cpus
            .iter()
            .filter(|c| w.allowed_cpus.as_ref().is_none_or(|a| a.contains(&c.0)))
            .collect();
        if candidates.is_empty() {
            unsatisfied.push(format!("{}: no CPU satisfies allowed affinity", w.id));
            continue;
        }
        let Some(chosen) = candidates.iter().min_by_key(|c| {
            let (cpu, socket, node, core, sibling, threaded) = ***c;
            let is_reserved = reserved.contains(&(node, core));
            let load = *used.get(&cpu).unwrap_or(&0);
            let node_load: u64 = cpus
                .iter()
                .filter(|x| x.2 == node)
                .map(|x| *used.get(&x.0).unwrap_or(&0))
                .sum();
            let remote_here =
                u64::from(w.preferred_node.is_some_and(|p| p != node)) * w.memory_bytes;
            let contention = if threaded {
                *core_load.get(&(node, core)).unwrap_or(&0)
            } else {
                0
            };
            let locality = if input.strategy == Strategy::LocalityWeighted {
                remote_here.saturating_mul(input.remote_memory_penalty)
            } else {
                u64::from(remote_here > 0)
            };
            let distribution = match input.strategy {
                Strategy::Compact => u64::MAX - node_load,
                Strategy::Spread => node_load,
                Strategy::LocalityWeighted => 0,
            };
            (
                is_reserved,
                locality,
                distribution,
                contention,
                load,
                socket,
                node,
                core,
                sibling,
                cpu,
            )
        }) else {
            unsatisfied.push(format!("{}: no eligible CPU", w.id));
            continue;
        };
        let chosen = **chosen;
        let (cpu, socket, node, core, sibling, threaded) = chosen;
        let violation = reserved.contains(&(node, core));
        if violation {
            unsatisfied.push(format!(
                "{}: placed on reserved core {} of node {}",
                w.id, core, node
            ));
        }
        let rem = if w.preferred_node.is_some_and(|p| p != node) {
            w.memory_bytes
        } else {
            0
        };
        remote = add(remote, rem)?;
        used.insert(cpu, add(*used.get(&cpu).unwrap_or(&0), w.weight)?);
        if threaded {
            core_load.insert(
                (node, core),
                add(*core_load.get(&(node, core)).unwrap_or(&0), w.weight)?,
            );
            core_workers.insert(
                (node, core),
                add(*core_workers.get(&(node, core)).unwrap_or(&0), 1)?,
            );
        }
        assignments.push(Assignment {
            worker_id: w.id.clone(),
            cpu,
            socket,
            node,
            core,
            sibling_index: sibling,
            load: w.weight,
            remote_memory_bytes: rem,
        });
    }
    assignments.sort_by(|a, b| a.worker_id.cmp(&b.worker_id));
    let reserved_violations = assignments
        .iter()
        .filter(|a| reserved.contains(&(a.node, a.core)))
        .count() as u64;
    let sibling_cost = core_load.iter().try_fold(0u64, |sum, (core, &load)| {
        let workers_on_core = core_workers.get(core).copied().unwrap_or(0);
        let contention = if workers_on_core > 1 { load } else { 0 };
        add(sum, contention)
    })?;
    let remote_cost = remote
        .checked_mul(input.remote_memory_penalty)
        .ok_or(PlannerError::Overflow)?;
    let total = add(add(remote_cost, sibling_cost)?, reserved_violations)?;
    Ok(Plan {
        schema_version: VERSION,
        strategy: input.strategy,
        assignments,
        costs: CostBreakdown {
            remote_memory_bytes: remote,
            remote_memory_cost: remote_cost,
            sibling_contention_cost: sibling_cost,
            reserved_core_violations: reserved_violations,
            total,
        },
        unsatisfied_constraints: unsatisfied,
    })
}
