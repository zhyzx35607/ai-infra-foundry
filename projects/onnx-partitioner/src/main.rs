use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    process::ExitCode,
};

const MAX_INPUT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NODES: usize = 50_000;
const MAX_EDGES: usize = 200_000;

#[derive(Parser)]
#[command(
    name = "onnx-partitioner",
    about = "Deterministic, constraint-aware ONNX graph placement planner"
)]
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
struct Input {
    providers: Vec<Provider>,
    nodes: Vec<Node>,
    #[serde(default)]
    tensor_sizes: BTreeMap<String, u64>,
    #[serde(default)]
    transfer_cost_per_byte: u64,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    name: String,
    memory_budget_bytes: u64,
    supported_ops: Vec<String>,
    #[serde(default)]
    op_costs: BTreeMap<String, u64>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    op: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
    memory_bytes: u64,
}
#[derive(Debug, Serialize)]
struct Plan {
    assignments: Vec<Assignment>,
    devices: Vec<DeviceUsage>,
    cut_edges: Vec<CutEdge>,
    total_compute_cost: u64,
    total_transfer_cost: u64,
    total_cost: u64,
    diagnostics: Vec<String>,
}
#[derive(Debug, Serialize)]
struct Assignment {
    node: String,
    op: String,
    provider: String,
    reason: String,
}
#[derive(Debug, Serialize)]
struct DeviceUsage {
    provider: String,
    estimated_memory_bytes: u64,
    memory_budget_bytes: u64,
}
#[derive(Debug, Serialize)]
struct CutEdge {
    tensor: String,
    producer: String,
    consumer: String,
    from: String,
    to: String,
    bytes: u64,
    estimated_cost: u64,
}
#[derive(Clone)]
struct Edge {
    tensor: String,
    from: usize,
    to: usize,
    bytes: u64,
}

fn invalid(msg: impl Into<String>) -> String {
    msg.into()
}
fn validate(i: &Input) -> Result<(Vec<usize>, Vec<Edge>), String> {
    if i.providers.is_empty() {
        return Err(invalid("input must define at least one provider"));
    }
    if i.nodes.len() > MAX_NODES {
        return Err(invalid(format!(
            "node limit exceeded: {} > {MAX_NODES}",
            i.nodes.len()
        )));
    }
    let mut providers = BTreeSet::new();
    for p in &i.providers {
        if p.name.is_empty() || !providers.insert(p.name.as_str()) {
            return Err(invalid("provider names must be non-empty and unique"));
        }
        if p.supported_ops.iter().any(String::is_empty) {
            return Err(invalid(format!(
                "provider {} has an empty operator name",
                p.name
            )));
        }
    }
    let mut ids = BTreeMap::new();
    let mut tensor_producers = BTreeMap::new();
    for (n, node) in i.nodes.iter().enumerate() {
        if node.id.is_empty() || node.op.is_empty() {
            return Err(invalid("node id and op must be non-empty"));
        }
        if ids.insert(node.id.as_str(), n).is_some() {
            return Err(invalid(format!("duplicate node id {}", node.id)));
        }
        for t in &node.outputs {
            if t.is_empty() || tensor_producers.insert(t.as_str(), n).is_some() {
                return Err(invalid(format!(
                    "tensor {t:?} has an empty or duplicate producer"
                )));
            }
        }
    }
    let mut edges = Vec::new();
    let mut indegree = vec![0usize; i.nodes.len()];
    let mut successors = vec![BTreeSet::new(); i.nodes.len()];
    for (consumer, node) in i.nodes.iter().enumerate() {
        for t in &node.inputs {
            if let Some(&producer) = tensor_producers.get(t.as_str()) {
                if producer == consumer {
                    return Err(invalid(format!(
                        "node {} consumes its own output {t}",
                        node.id
                    )));
                }
                edges.push(Edge {
                    tensor: t.clone(),
                    from: producer,
                    to: consumer,
                    bytes: *i.tensor_sizes.get(t).unwrap_or(&0),
                });
                if successors[producer].insert(consumer) {
                    indegree[consumer] += 1;
                }
            }
        }
    }
    if edges.len() > MAX_EDGES {
        return Err(invalid(format!(
            "edge limit exceeded: {} > {MAX_EDGES}",
            edges.len()
        )));
    }
    let mut ready: BTreeSet<(String, usize)> = indegree
        .iter()
        .enumerate()
        .filter(|(_, d)| **d == 0)
        .map(|(n, _)| (i.nodes[n].id.clone(), n))
        .collect();
    let mut order = Vec::with_capacity(i.nodes.len());
    while let Some(item) = ready.iter().next().cloned() {
        ready.remove(&item);
        let n = item.1;
        order.push(n);
        for &s in &successors[n] {
            indegree[s] -= 1;
            if indegree[s] == 0 {
                ready.insert((i.nodes[s].id.clone(), s));
            }
        }
    }
    if order.len() != i.nodes.len() {
        return Err(invalid("graph contains a cycle"));
    }
    Ok((order, edges))
}
fn plan(i: &Input) -> Result<Plan, String> {
    let (order, edges) = validate(i)?;
    let mut provider_order: Vec<usize> = (0..i.providers.len()).collect();
    provider_order.sort_by(|a, b| i.providers[*a].name.cmp(&i.providers[*b].name));
    let mut assigned = vec![None; i.nodes.len()];
    let mut used = vec![0u64; i.providers.len()];
    let mut reasons = vec![String::new(); i.nodes.len()];
    for &n in &order {
        let node = &i.nodes[n];
        let mut best: Option<(u64, usize)> = None;
        let mut blocked = Vec::new();
        for &pidx in &provider_order {
            let p = &i.providers[pidx];
            if !p.supported_ops.iter().any(|op| op == &node.op) {
                blocked.push(format!("{} does not support {}", p.name, node.op));
                continue;
            }
            let Some(next_mem) = used[pidx].checked_add(node.memory_bytes) else {
                blocked.push(format!("{} memory arithmetic overflow", p.name));
                continue;
            };
            if next_mem > p.memory_budget_bytes {
                blocked.push(format!(
                    "{} needs {} more bytes ({} used, {} budget)",
                    p.name,
                    next_mem.saturating_sub(p.memory_budget_bytes),
                    used[pidx],
                    p.memory_budget_bytes
                ));
                continue;
            }
            let compute = *p.op_costs.get(&node.op).unwrap_or(&1);
            let transfer = edges
                .iter()
                .filter(|e| {
                    (e.from == n && assigned[e.to].is_some())
                        || (e.to == n && assigned[e.from].is_some())
                })
                .try_fold(0u64, |sum, e| {
                    let other = if e.from == n { e.to } else { e.from };
                    if assigned[other] == Some(pidx) {
                        Some(sum)
                    } else {
                        sum.checked_add(e.bytes.checked_mul(i.transfer_cost_per_byte)?)
                    }
                });
            let Some(score) = transfer.and_then(|t| compute.checked_add(t)) else {
                return Err("cost arithmetic overflow".into());
            };
            if best
                .map(|b| score < b.0 || (score == b.0 && p.name < i.providers[b.1].name))
                .unwrap_or(true)
            {
                best = Some((score, pidx));
            }
        }
        let Some((_, pidx)) = best else {
            return Err(format!(
                "infeasible at node {} ({}): {}",
                node.id,
                node.op,
                blocked.join("; ")
            ));
        };
        let compute = i.providers[pidx]
            .op_costs
            .get(&node.op)
            .copied()
            .unwrap_or(1);
        let transfer: u64 = edges
            .iter()
            .filter(|e| {
                (e.from == n && assigned[e.to].is_some())
                    || (e.to == n && assigned[e.from].is_some())
            })
            .map(|e| {
                if assigned[if e.from == n { e.to } else { e.from }] == Some(pidx) {
                    0
                } else {
                    e.bytes.saturating_mul(i.transfer_cost_per_byte)
                }
            })
            .sum();
        reasons[n] = format!(
            "lowest feasible incremental cost: compute {compute} + transfer {transfer}; {}",
            blocked.join("; ")
        );
        used[pidx] += node.memory_bytes;
        assigned[n] = Some(pidx);
    }
    // Deterministic coordinate descent reduces greedy-order artifacts while preserving all constraints.
    for _ in 0..4 {
        let mut changed = false;
        for &n in &order {
            let old = assigned[n].unwrap();
            let node = &i.nodes[n];
            let current_local = local_cost(i, n, old, &assigned, &edges)?;
            let mut best = (current_local, old);
            for &p in &provider_order {
                if p == old || !i.providers[p].supported_ops.contains(&node.op) {
                    continue;
                }
                let available = used[p]
                    .checked_add(node.memory_bytes)
                    .ok_or("memory arithmetic overflow")?;
                if available > i.providers[p].memory_budget_bytes {
                    continue;
                }
                let score = local_cost(i, n, p, &assigned, &edges)?;
                if score < best.0
                    || (score == best.0 && i.providers[p].name < i.providers[best.1].name)
                {
                    best = (score, p);
                }
            }
            if best.1 != old {
                used[old] -= node.memory_bytes;
                used[best.1] += node.memory_bytes;
                assigned[n] = Some(best.1);
                reasons[n].push_str(&format!(
                    "; refined to {} by local cost reduction",
                    i.providers[best.1].name
                ));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut assignments = Vec::new();
    let mut compute = 0u64;
    for (n, node) in i.nodes.iter().enumerate() {
        let p = assigned[n].unwrap();
        let c = i.providers[p].op_costs.get(&node.op).copied().unwrap_or(1);
        compute = compute.checked_add(c).ok_or("compute cost overflow")?;
        assignments.push(Assignment {
            node: node.id.clone(),
            op: node.op.clone(),
            provider: i.providers[p].name.clone(),
            reason: reasons[n].clone(),
        });
    }
    assignments.sort_by(|a, b| a.node.cmp(&b.node));
    let mut cut_edges = Vec::new();
    let mut transfer = 0u64;
    for e in &edges {
        let a = assigned[e.from].unwrap();
        let b = assigned[e.to].unwrap();
        if a != b {
            let cost = e
                .bytes
                .checked_mul(i.transfer_cost_per_byte)
                .ok_or("transfer cost overflow")?;
            transfer = transfer.checked_add(cost).ok_or("transfer cost overflow")?;
            cut_edges.push(CutEdge {
                tensor: e.tensor.clone(),
                producer: i.nodes[e.from].id.clone(),
                consumer: i.nodes[e.to].id.clone(),
                from: i.providers[a].name.clone(),
                to: i.providers[b].name.clone(),
                bytes: e.bytes,
                estimated_cost: cost,
            });
        }
    }
    cut_edges.sort_by(|a, b| {
        (&a.tensor, &a.producer, &a.consumer).cmp(&(&b.tensor, &b.producer, &b.consumer))
    });
    let devices = provider_order
        .iter()
        .map(|&p| DeviceUsage {
            provider: i.providers[p].name.clone(),
            estimated_memory_bytes: used[p],
            memory_budget_bytes: i.providers[p].memory_budget_bytes,
        })
        .collect();
    let total_cost = compute.checked_add(transfer).ok_or("total cost overflow")?;
    Ok(Plan{assignments,devices,cut_edges,total_compute_cost:compute,total_transfer_cost:transfer,total_cost,diagnostics:vec!["Greedy topological placement followed by up to four deterministic local-improvement passes; costs are estimates, not measured latency.".into()]})
}
fn local_cost(
    i: &Input,
    n: usize,
    p: usize,
    assigned: &[Option<usize>],
    edges: &[Edge],
) -> Result<u64, String> {
    let mut c = i.providers[p]
        .op_costs
        .get(&i.nodes[n].op)
        .copied()
        .unwrap_or(1);
    for e in edges.iter().filter(|e| e.from == n || e.to == n) {
        let other = if e.from == n { e.to } else { e.from };
        if assigned[other].is_some() && assigned[other] != Some(p) {
            c = c
                .checked_add(
                    e.bytes
                        .checked_mul(i.transfer_cost_per_byte)
                        .ok_or("transfer cost overflow")?,
                )
                .ok_or("transfer cost overflow")?;
        }
    }
    Ok(c)
}
fn run() -> Result<(), String> {
    let cli = Cli::parse();
    match cli.command {
        Command::Plan { input, output } => {
            let metadata = fs::metadata(&input)
                .map_err(|e| format!("cannot read {}: {e}", input.display()))?;
            if metadata.len() > MAX_INPUT_BYTES {
                return Err(format!(
                    "input byte limit exceeded: {} > {MAX_INPUT_BYTES}",
                    metadata.len()
                ));
            }
            let raw = fs::read(&input).map_err(|e| e.to_string())?;
            let parsed: Input =
                serde_json::from_slice(&raw).map_err(|e| format!("invalid graph JSON: {e}"))?;
            let result = plan(&parsed)?;
            let bytes = serde_json::to_vec_pretty(&result).map_err(|e| e.to_string())?;
            if let Some(path) = output {
                fs::write(path, bytes).map_err(|e| e.to_string())?;
            } else {
                println!("{}", String::from_utf8(bytes).unwrap());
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
    fn sample() -> Input {
        serde_json::from_str(r#"{"providers":[{"name":"cpu","memory_budget_bytes":100,"supported_ops":["A","B"],"op_costs":{"A":20,"B":8}},{"name":"gpu","memory_budget_bytes":100,"supported_ops":["A"],"op_costs":{"A":1}}],"tensor_sizes":{"t":10},"transfer_cost_per_byte":1,"nodes":[{"id":"a","op":"A","inputs":[],"outputs":["t"],"memory_bytes":10},{"id":"b","op":"B","inputs":["t"],"outputs":["u"],"memory_bytes":10}]}"#).unwrap()
    }
    #[test]
    fn unsupported_op_and_cut_are_explained() {
        let p = plan(&sample()).unwrap();
        assert_eq!(
            p.assignments
                .iter()
                .find(|a| a.node == "b")
                .unwrap()
                .provider,
            "cpu"
        );
        assert_eq!(p.cut_edges.len(), 1);
        assert_eq!(p.total_transfer_cost, 10);
    }
    #[test]
    fn rejects_cycles_and_memory_infeasibility() {
        let mut i = sample();
        i.nodes[0].inputs.push("u".into());
        assert!(plan(&i).unwrap_err().contains("cycle"));
        let mut i = sample();
        i.nodes[1].memory_bytes = 101;
        assert!(plan(&i).unwrap_err().contains("infeasible"));
    }
}
