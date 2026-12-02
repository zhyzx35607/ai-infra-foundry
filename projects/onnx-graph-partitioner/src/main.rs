use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    process::ExitCode,
};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NODES: usize = 50_000;
const MAX_EDGES: usize = 200_000;

#[derive(Parser)]
#[command(about = "Offline ONNX-style graph partition cost planner")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Plan {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Graph {
    devices: Vec<Device>,
    nodes: Vec<Node>,
    #[serde(default)]
    tensors: BTreeMap<String, Tensor>,
    #[serde(default)]
    transfer_cost_per_byte: u64,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tensor {
    shape: Vec<u64>,
    #[serde(default = "default_element_bytes")]
    element_bytes: u64,
}
fn default_element_bytes() -> u64 {
    4
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    name: String,
    memory_limit_bytes: u64,
    supported_ops: Vec<String>,
    #[serde(default)]
    compute_costs: BTreeMap<String, u64>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    op: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
    #[serde(default)]
    compute: u64,
    #[serde(default)]
    affinity: Option<String>,
    #[serde(default)]
    workspace_bytes: u64,
}
#[derive(Clone)]
struct Edge {
    tensor: String,
    from: usize,
    to: usize,
    bytes: u64,
}
struct ValidatedGraph {
    order: Vec<usize>,
    edges: Vec<Edge>,
}
#[derive(Debug, Serialize)]
struct Plan {
    strategy: String,
    feasible: bool,
    assignments: Vec<Assignment>,
    devices: Vec<DevicePlan>,
    boundaries: Vec<Boundary>,
    compute_cost: u64,
    transfer_cost: u64,
    total_cost: u64,
    violations: Vec<String>,
}
#[derive(Debug, Serialize)]
struct Assignment {
    node: String,
    op: String,
    device: String,
    reason: String,
}
#[derive(Debug, Serialize)]
struct DevicePlan {
    device: String,
    peak_live_bytes: u64,
    memory_limit_bytes: u64,
}
#[derive(Debug, Serialize)]
struct Boundary {
    tensor: String,
    producer: String,
    consumer: String,
    from: String,
    to: String,
    bytes: u64,
    cost: u64,
}

fn validate(g: &Graph) -> Result<ValidatedGraph, String> {
    if g.devices.is_empty() {
        return Err("at least one device is required".into());
    }
    if g.nodes.len() > MAX_NODES {
        return Err(format!(
            "node limit exceeded: {} > {MAX_NODES}",
            g.nodes.len()
        ));
    }
    let mut names = BTreeSet::new();
    for d in &g.devices {
        if d.name.is_empty() || !names.insert(&d.name) {
            return Err("device names must be non-empty and unique".into());
        }
    }
    let mut ids = BTreeMap::new();
    let mut producer = BTreeMap::new();
    for (i, n) in g.nodes.iter().enumerate() {
        if n.id.is_empty() || n.op.is_empty() || ids.insert(&n.id, i).is_some() {
            return Err("node ids and operators must be non-empty and ids unique".into());
        }
        for t in &n.outputs {
            if t.is_empty() || producer.insert(t, i).is_some() {
                return Err(format!("tensor {t:?} has empty or duplicate producer"));
            }
        }
    }
    let mut sizes = BTreeMap::new();
    for (name, t) in &g.tensors {
        if name.is_empty() || t.element_bytes == 0 {
            return Err(format!("tensor {name:?} has invalid element size"));
        }
        let bytes = t
            .shape
            .iter()
            .try_fold(t.element_bytes, |acc, dim| acc.checked_mul(*dim))
            .ok_or_else(|| format!("tensor {name} size overflows"))?;
        sizes.insert(name.as_str(), bytes);
    }
    let mut edges = Vec::new();
    let mut indegree = vec![0; g.nodes.len()];
    let mut succ = vec![BTreeSet::new(); g.nodes.len()];
    for (to, node) in g.nodes.iter().enumerate() {
        for t in &node.inputs {
            if let Some(&from) = producer.get(t) {
                if from == to {
                    return Err(format!("node {} consumes its own output {t}", node.id));
                }
                edges.push(Edge {
                    tensor: t.clone(),
                    from,
                    to,
                    bytes: sizes.get(t.as_str()).copied().unwrap_or(0),
                });
                if succ[from].insert(to) {
                    indegree[to] += 1;
                }
            }
        }
    }
    if edges.len() > MAX_EDGES {
        return Err(format!(
            "edge limit exceeded: {} > {MAX_EDGES}",
            edges.len()
        ));
    }
    let mut ready: BTreeSet<(String, usize)> = indegree
        .iter()
        .enumerate()
        .filter(|(_, d)| **d == 0)
        .map(|(i, _)| (g.nodes[i].id.clone(), i))
        .collect();
    let mut order = Vec::new();
    while let Some(item) = ready.iter().next().cloned() {
        ready.remove(&item);
        order.push(item.1);
        for &to in &succ[item.1] {
            indegree[to] -= 1;
            if indegree[to] == 0 {
                ready.insert((g.nodes[to].id.clone(), to));
            }
        }
    }
    if order.len() != g.nodes.len() {
        return Err("graph contains a cycle".into());
    }
    Ok(ValidatedGraph { order, edges })
}

fn peak_memory(
    g: &Graph,
    edges: &[Edge],
    assigned: &[Option<usize>],
    device: usize,
) -> Result<u64, String> {
    let mut event: BTreeMap<usize, (u64, u64)> = BTreeMap::new();
    for (n, node) in g.nodes.iter().enumerate() {
        if assigned[n] == Some(device) {
            let end = n;
            let start = n;
            let pair = event.entry(start).or_default();
            pair.1 = pair
                .1
                .checked_add(node.workspace_bytes)
                .ok_or("memory arithmetic overflow")?;
            let _ = end;
        }
    }
    let mut last_use = BTreeMap::new();
    for e in edges {
        last_use
            .entry(e.from)
            .and_modify(|v: &mut usize| *v = (*v).max(e.to))
            .or_insert(e.to);
    }
    let mut live = 0u64;
    let mut peak = 0u64;
    for n in 0..g.nodes.len() {
        for e in edges.iter().filter(|e| {
            e.to == n && assigned[e.from] == Some(device) && assigned[e.to] == Some(device)
        }) {
            live = live
                .checked_add(e.bytes)
                .ok_or("memory arithmetic overflow")?;
        }
        if assigned[n] == Some(device) {
            live = live
                .checked_add(g.nodes[n].workspace_bytes)
                .ok_or("memory arithmetic overflow")?;
        }
        peak = peak.max(live);
        for e in edges.iter().filter(|e| {
            e.from == n
                && last_use.get(&e.from) == Some(&n)
                && assigned[e.from] == Some(device)
                && assigned[e.to] == Some(device)
        }) {
            live = live.saturating_sub(e.bytes);
        }
        if assigned[n] == Some(device) {
            live = live.saturating_sub(g.nodes[n].workspace_bytes);
        }
    }
    Ok(peak)
}

fn build_plan(
    g: &Graph,
    order: &[usize],
    edges: &[Edge],
    strategy: &str,
    assigned: Vec<Option<usize>>,
    reasons: Vec<String>,
) -> Result<Plan, String> {
    let mut violations = Vec::new();
    let mut devices = Vec::new();
    for (didx, d) in g.devices.iter().enumerate() {
        let peak = peak_memory(g, edges, &assigned, didx)?;
        if peak > d.memory_limit_bytes {
            violations.push(format!(
                "device {} peak live memory {} exceeds limit {}",
                d.name, peak, d.memory_limit_bytes
            ));
        }
        devices.push(DevicePlan {
            device: d.name.clone(),
            peak_live_bytes: peak,
            memory_limit_bytes: d.memory_limit_bytes,
        });
    }
    let mut assignments = Vec::new();
    let mut compute_cost = 0u64;
    for &i in order {
        if let Some(d) = assigned[i] {
            let node = &g.nodes[i];
            let unit = g.devices[d]
                .compute_costs
                .get(&node.op)
                .copied()
                .unwrap_or(1);
            let cost = unit
                .checked_mul(node.compute.max(1))
                .ok_or("compute cost overflow")?;
            compute_cost = compute_cost
                .checked_add(cost)
                .ok_or("compute cost overflow")?;
            assignments.push(Assignment {
                node: node.id.clone(),
                op: node.op.clone(),
                device: g.devices[d].name.clone(),
                reason: reasons[i].clone(),
            });
        }
    }
    assignments.sort_by(|a, b| a.node.cmp(&b.node));
    let mut boundaries = Vec::new();
    let mut transfer_cost = 0u64;
    for e in edges {
        if let (Some(a), Some(b)) = (assigned[e.from], assigned[e.to]) {
            if a != b {
                let cost = e
                    .bytes
                    .checked_mul(g.transfer_cost_per_byte)
                    .ok_or("transfer cost overflow")?;
                transfer_cost = transfer_cost
                    .checked_add(cost)
                    .ok_or("transfer cost overflow")?;
                boundaries.push(Boundary {
                    tensor: e.tensor.clone(),
                    producer: g.nodes[e.from].id.clone(),
                    consumer: g.nodes[e.to].id.clone(),
                    from: g.devices[a].name.clone(),
                    to: g.devices[b].name.clone(),
                    bytes: e.bytes,
                    cost,
                });
            }
        }
    }
    boundaries.sort_by(|a, b| {
        (&a.tensor, &a.producer, &a.consumer).cmp(&(&b.tensor, &b.producer, &b.consumer))
    });
    let total_cost = compute_cost
        .checked_add(transfer_cost)
        .ok_or("total cost overflow")?;
    Ok(Plan {
        strategy: strategy.into(),
        feasible: violations.is_empty(),
        assignments,
        devices,
        boundaries,
        compute_cost,
        transfer_cost,
        total_cost,
        violations,
    })
}

fn plan(g: &Graph, strategy: &str) -> Result<Plan, String> {
    let ValidatedGraph { order, edges } = validate(g)?;
    let mut assigned = vec![None; g.nodes.len()];
    let mut reasons = vec![String::new(); g.nodes.len()];
    let mut device_order: Vec<usize> = (0..g.devices.len()).collect();
    device_order.sort_by(|a, b| g.devices[*a].name.cmp(&g.devices[*b].name));
    for &n in &order {
        let node = &g.nodes[n];
        let mut candidates = Vec::new();
        let mut failures = Vec::new();
        for &d in &device_order {
            let device = &g.devices[d];
            if !device.supported_ops.iter().any(|op| op == &node.op) {
                failures.push(format!("{} lacks operator {}", device.name, node.op));
                continue;
            }
            if strategy == "affinity" {
                if let Some(a) = &node.affinity {
                    if a != &device.name {
                        failures.push(format!("{} does not match affinity {a}", device.name));
                        continue;
                    }
                }
            }
            assigned[n] = Some(d);
            let peak = peak_memory(g, &edges, &assigned, d)?;
            assigned[n] = None;
            if peak > device.memory_limit_bytes {
                failures.push(format!(
                    "{} projected peak {} exceeds limit {}",
                    device.name, peak, device.memory_limit_bytes
                ));
                continue;
            }
            let compute = device
                .compute_costs
                .get(&node.op)
                .copied()
                .unwrap_or(1)
                .checked_mul(node.compute.max(1))
                .ok_or("compute cost overflow")?;
            let transfer = edges
                .iter()
                .filter(|e| {
                    (e.from == n && assigned[e.to].is_some())
                        || (e.to == n && assigned[e.from].is_some())
                })
                .try_fold(0u64, |sum, e| {
                    let other = if e.from == n { e.to } else { e.from };
                    if assigned[other] == Some(d) {
                        Some(sum)
                    } else {
                        sum.checked_add(e.bytes.checked_mul(g.transfer_cost_per_byte)?)
                    }
                })
                .ok_or("transfer cost overflow")?;
            candidates.push((
                compute.checked_add(transfer).ok_or("cost overflow")?,
                device.name.clone(),
                d,
                compute,
                transfer,
            ));
        }
        if strategy == "contiguous" && !candidates.is_empty() {
            let position = order.iter().position(|&x| x == n).unwrap_or(0);
            let prev = order[..position].iter().rev().find_map(|&x| assigned[x]);
            if let Some(p) = prev {
                if candidates.iter().any(|x| x.2 == p) {
                    candidates.retain(|x| x.2 == p);
                }
            }
        }
        candidates.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        if let Some((_, _, d, c, t)) = candidates.first() {
            assigned[n] = Some(*d);
            reasons[n] = format!(
                "selected {} with incremental compute {c} and boundary transfer {t}",
                g.devices[*d].name
            );
        } else {
            reasons[n] = format!("unassigned: {}", failures.join("; "));
        }
    }
    let result = build_plan(g, &order, &edges, strategy, assigned, reasons)?;
    let mut result = result;
    for a in &result.assignments {
        let _ = a;
    }
    if result.assignments.len() != g.nodes.len() {
        for n in &g.nodes {
            if !result.assignments.iter().any(|a| a.node == n.id) {
                result.violations.push(format!(
                    "node {} has no feasible device: no supported placement within memory limits",
                    n.id
                ));
            }
        }
        result.feasible = false;
    }
    Ok(result)
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    match cli.command {
        Command::Plan { input, output } => {
            let meta = fs::metadata(&input)
                .map_err(|e| format!("cannot read {}: {e}", input.display()))?;
            if meta.len() > MAX_BYTES {
                return Err(format!("input exceeds {MAX_BYTES} bytes"));
            }
            let bytes = fs::read(input).map_err(|e| e.to_string())?;
            let graph: Graph =
                serde_json::from_slice(&bytes).map_err(|e| format!("invalid graph JSON: {e}"))?;
            let mut plans = vec![plan(&graph, "contiguous")?, plan(&graph, "affinity")?];
            plans.sort_by(|a, b| {
                (a.feasible, a.total_cost, &a.strategy).cmp(&(
                    b.feasible,
                    b.total_cost,
                    &b.strategy,
                ))
            });
            let out = serde_json::to_vec_pretty(&plans).map_err(|e| e.to_string())?;
            if let Some(path) = output {
                fs::write(path, out).map_err(|e| e.to_string())?;
            } else {
                println!("{}", String::from_utf8(out).unwrap());
            }
        }
    }
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Graph {
        serde_json::from_str(r#"{"devices":[{"name":"cpu","memory_limit_bytes":128,"supported_ops":["A","B"],"compute_costs":{"A":4,"B":4}},{"name":"gpu","memory_limit_bytes":128,"supported_ops":["A","B"],"compute_costs":{"A":1,"B":1}}],"tensors":{"x":{"shape":[4],"element_bytes":4}},"transfer_cost_per_byte":2,"nodes":[{"id":"a","op":"A","inputs":[],"outputs":["x"],"compute":1,"workspace_bytes":8},{"id":"b","op":"B","inputs":["x"],"outputs":["y"],"compute":1,"workspace_bytes":8}]}"#).unwrap()
    }
    #[test]
    fn deterministic_and_accounts_boundary() {
        let mut g = fixture();
        g.nodes[0].affinity = Some("gpu".into());
        g.nodes[1].affinity = Some("cpu".into());
        let a = plan(&g, "affinity").unwrap();
        let b = plan(&g, "affinity").unwrap();
        assert_eq!(a.total_cost, b.total_cost);
        assert_eq!(a.boundaries.len(), 1);
        assert_eq!(a.transfer_cost, 32);
    }
    #[test]
    fn shape_and_memory_constraints_are_checked() {
        let mut g = fixture();
        g.devices[0].memory_limit_bytes = 1;
        g.devices[1].memory_limit_bytes = 1;
        let p = plan(&g, "contiguous").unwrap();
        assert!(!p.feasible);
        assert!(!p.violations.is_empty());
        g.tensors.get_mut("x").unwrap().shape = vec![u64::MAX, 2];
        assert!(plan(&g, "affinity").unwrap_err().contains("overflows"));
    }
}
