use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
};

const VERSION: u32 = 1;
const MAX_NODES: usize = 256;
const MAX_CPUS: usize = 65_536;
const MAX_WORKERS: usize = 100_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Topology {
    pub nodes: Vec<Node>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Node {
    pub id: u32,
    pub memory_bytes: u64,
    pub cpus: Vec<u32>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Worker {
    pub id: String,
    pub weight: u64,
    pub memory_bytes: u64,
    #[serde(default)]
    pub preferred_node: Option<u32>,
    #[serde(default)]
    pub pinned_cpu: Option<u32>,
    #[serde(default)]
    pub allowed_cpus: Option<Vec<u32>>,
    #[serde(default)]
    pub isolated: bool,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    LocalityFirst,
    BalancedLoad,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Input {
    pub schema_version: u32,
    pub topology: Topology,
    pub workers: Vec<Worker>,
    pub strategy: Strategy,
    #[serde(default = "default_penalty")]
    pub remote_memory_penalty: u64,
}
const fn default_penalty() -> u64 {
    1
}
#[derive(Clone, Debug, Serialize)]
pub struct Assignment {
    pub worker_id: String,
    pub cpu: u32,
    pub node: u32,
    pub load: u64,
    pub remote_memory_bytes: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct NodeLoad {
    pub node: u32,
    pub load: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub schema_version: u32,
    pub strategy: Strategy,
    pub assignments: Vec<Assignment>,
    pub node_loads: Vec<NodeLoad>,
    pub cross_node_memory_bytes: u64,
    pub cross_node_memory_penalty: u64,
    pub load_imbalance: u64,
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

/// Build a deterministic placement plan for a validated topology and worker set.
///
/// # Errors
/// Returns an error when relationships are invalid or an aggregate cost overflows.
pub fn plan(input: &Input) -> Result<Plan, PlannerError> {
    if input.schema_version != VERSION {
        return Err(PlannerError::Invalid("unsupported schema_version".into()));
    }
    if input.topology.nodes.len() > MAX_NODES || input.workers.len() > MAX_WORKERS {
        return Err(PlannerError::Invalid(
            "topology or worker limit exceeded".into(),
        ));
    }
    let mut nodes = BTreeMap::new();
    let mut cpu_node = BTreeMap::new();
    let mut total_cpus = 0usize;
    for node in &input.topology.nodes {
        if nodes.insert(node.id, node).is_some() {
            return Err(PlannerError::Invalid("duplicate node id".into()));
        }
        total_cpus += node.cpus.len();
        for &cpu in &node.cpus {
            if cpu_node.insert(cpu, node.id).is_some() {
                return Err(PlannerError::Invalid(
                    "CPU appears in multiple topology nodes".into(),
                ));
            }
        }
    }
    if total_cpus > MAX_CPUS {
        return Err(PlannerError::Invalid("CPU limit exceeded".into()));
    }
    validate_workers(input, &nodes, &cpu_node)?;
    let mut assignments = Vec::new();
    let mut cpu_load: HashMap<u32, u64> = HashMap::new();
    let mut node_load: BTreeMap<u32, u64> = nodes.keys().map(|&id| (id, 0)).collect();
    let mut remote_bytes = 0u64;
    let mut unsatisfied = Vec::new();
    let mut workers: Vec<&Worker> = input.workers.iter().collect();
    workers.sort_by(|a, b| b.weight.cmp(&a.weight).then_with(|| a.id.cmp(&b.id)));
    for worker in workers {
        let eligible = eligible_cpus(worker, &cpu_node);
        let feasible = feasible_cpus(worker, &eligible, &nodes, &cpu_node, &cpu_load);
        let candidates = if feasible.is_empty() {
            &eligible
        } else {
            &feasible
        };
        if candidates.is_empty() {
            unsatisfied.push(format!(
                "{}: no CPU satisfies allowed/pinned affinity",
                worker.id
            ));
            continue;
        }
        if worker.isolated && feasible.is_empty() {
            unsatisfied.push(format!(
                "{}: isolation constraint cannot be satisfied",
                worker.id
            ));
        }
        let cpu = select_cpu(
            candidates,
            worker,
            input.strategy,
            &cpu_node,
            &cpu_load,
            &node_load,
        );
        let node = cpu_node[&cpu];
        let remote = if worker.preferred_node.is_some_and(|p| p != node) {
            worker.memory_bytes
        } else {
            0
        };
        let load = add(*cpu_load.get(&cpu).unwrap_or(&0), worker.weight)?;
        cpu_load.insert(cpu, load);
        node_load.insert(node, add(node_load[&node], worker.weight)?);
        remote_bytes = add(remote_bytes, remote)?;
        assignments.push(Assignment {
            worker_id: worker.id.clone(),
            cpu,
            node,
            load: worker.weight,
            remote_memory_bytes: remote,
        });
    }
    make_plan(input, assignments, node_load, remote_bytes, unsatisfied)
}

fn validate_workers(
    input: &Input,
    nodes: &BTreeMap<u32, &Node>,
    cpu_node: &BTreeMap<u32, u32>,
) -> Result<(), PlannerError> {
    let mut ids = BTreeSet::new();
    for worker in &input.workers {
        if worker.id.is_empty() || !ids.insert(&worker.id) {
            return Err(PlannerError::Invalid(
                "worker ids must be nonempty and unique".into(),
            ));
        }
        if worker.weight == 0 {
            return Err(PlannerError::Invalid(format!(
                "worker {} weight must be positive",
                worker.id
            )));
        }
        if let Some(n) = worker.preferred_node {
            if !nodes.contains_key(&n) {
                return Err(PlannerError::Invalid(format!(
                    "worker {} references unknown preferred node",
                    worker.id
                )));
            }
        }
        if let Some(pin) = worker.pinned_cpu {
            if !cpu_node.contains_key(&pin) {
                return Err(PlannerError::Invalid(format!(
                    "worker {} pins unknown CPU",
                    worker.id
                )));
            }
        }
        if let Some(allowed) = &worker.allowed_cpus {
            for cpu in allowed {
                if !cpu_node.contains_key(cpu) {
                    return Err(PlannerError::Invalid(format!(
                        "worker {} allows unknown CPU",
                        worker.id
                    )));
                }
            }
        }
    }
    Ok(())
}

fn eligible_cpus(worker: &Worker, cpu_node: &BTreeMap<u32, u32>) -> Vec<u32> {
    if let Some(cpu) = worker.pinned_cpu {
        return vec![cpu];
    }
    cpu_node
        .keys()
        .copied()
        .filter(|cpu| {
            worker
                .allowed_cpus
                .as_ref()
                .is_none_or(|set| set.contains(cpu))
        })
        .collect()
}

fn feasible_cpus(
    worker: &Worker,
    eligible: &[u32],
    nodes: &BTreeMap<u32, &Node>,
    cpu_node: &BTreeMap<u32, u32>,
    cpu_load: &HashMap<u32, u64>,
) -> Vec<u32> {
    eligible
        .iter()
        .copied()
        .filter(|cpu| {
            let node = nodes[&cpu_node[cpu]];
            !worker.isolated || node.cpus.len() == 1 || !cpu_load.contains_key(cpu)
        })
        .collect()
}

fn select_cpu(
    candidates: &[u32],
    worker: &Worker,
    strategy: Strategy,
    cpu_node: &BTreeMap<u32, u32>,
    cpu_load: &HashMap<u32, u64>,
    node_load: &BTreeMap<u32, u64>,
) -> u32 {
    candidates
        .iter()
        .min_by_key(|&&cpu| {
            let node = cpu_node[&cpu];
            let remote = if worker
                .preferred_node
                .is_some_and(|preferred| preferred != node)
            {
                worker.memory_bytes
            } else {
                0
            };
            let load = *cpu_load.get(&cpu).unwrap_or(&0);
            match strategy {
                Strategy::LocalityFirst => (u8::from(remote > 0), remote, load, node, cpu),
                Strategy::BalancedLoad => {
                    (0, node_load[&node].saturating_add(load), remote, node, cpu)
                }
            }
        })
        .copied()
        .unwrap_or(candidates[0])
}

fn make_plan(
    input: &Input,
    mut assignments: Vec<Assignment>,
    node_load: BTreeMap<u32, u64>,
    remote_bytes: u64,
    unsatisfied: Vec<String>,
) -> Result<Plan, PlannerError> {
    assignments.sort_by(|a, b| a.worker_id.cmp(&b.worker_id));
    let min = *node_load.values().min().unwrap_or(&0);
    let max = *node_load.values().max().unwrap_or(&0);
    let imbalance = max - min;
    Ok(Plan {
        schema_version: VERSION,
        strategy: input.strategy,
        assignments,
        node_loads: node_load
            .into_iter()
            .map(|(node, load)| NodeLoad { node, load })
            .collect(),
        cross_node_memory_bytes: remote_bytes,
        cross_node_memory_penalty: remote_bytes
            .checked_mul(input.remote_memory_penalty)
            .ok_or(PlannerError::Overflow)?,
        load_imbalance: imbalance,
        unsatisfied_constraints: unsatisfied,
    })
}
