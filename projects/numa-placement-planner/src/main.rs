use serde::{Deserialize, Serialize};
use std::{env, fs, process};

const MAX_NODES: usize = 64;
const MAX_CPUS_PER_NODE: usize = 4096;
const MAX_WORKERS: usize = 4096;
const MAX_REGIONS: usize = 4096;

#[derive(Debug, Clone, Deserialize)]
struct Input {
    topology: Topology,
    workload: Workload,
    policy: Policy,
}

#[derive(Debug, Clone, Deserialize)]
struct Topology {
    nodes: Vec<Node>,
}

#[derive(Debug, Clone, Deserialize)]
struct Node {
    id: usize,
    cpus: Vec<usize>,
    memory_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct Workload {
    workers: Vec<Worker>,
    regions: Vec<Region>,
    // Matrix rows are regions; columns are nodes, expressed as access bytes.
    access_bytes: Vec<Vec<u64>>,
}

#[derive(Debug, Clone, Deserialize)]
struct Worker {
    id: String,
    allowed_cpus: Vec<usize>,
    preferred_node: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
struct Region {
    id: String,
    size_bytes: u64,
    preferred_node: Option<usize>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Policy {
    LocalityFirst,
    CapacityConstrained,
    Balanced,
}

#[derive(Debug, Serialize)]
struct Output {
    policy: Policy,
    workers: Vec<WorkerPlacement>,
    regions: Vec<RegionPlacement>,
    cost: Cost,
    capacity_violations: Vec<String>,
}

#[derive(Debug, Serialize)]
struct WorkerPlacement {
    worker: String,
    node: usize,
    cpu: usize,
    reason: String,
}

#[derive(Debug, Serialize)]
struct RegionPlacement {
    region: String,
    node: usize,
    reason: String,
}

#[derive(Debug, Serialize)]
struct Cost {
    local_access_bytes: u64,
    remote_access_bytes: u64,
    estimated_penalty_bytes: u64,
    total_access_bytes: u64,
}

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("numa-placement-planner: {message}");
    process::exit(2)
}

fn validate(input: &Input) -> Result<(), String> {
    let nodes = &input.topology.nodes;
    let workload = &input.workload;
    if nodes.is_empty() || nodes.len() > MAX_NODES { return Err(format!("node count must be 1..={MAX_NODES}")); }
    if workload.workers.len() > MAX_WORKERS || workload.regions.len() > MAX_REGIONS { return Err("workload exceeds bounded worker or region count".into()); }
    let mut node_ids = Vec::new();
    let mut cpus = Vec::new();
    for node in nodes {
        if node.cpus.is_empty() || node.cpus.len() > MAX_CPUS_PER_NODE { return Err(format!("node {} CPU count out of bounds", node.id)); }
        if node_ids.contains(&node.id) { return Err(format!("duplicate node id {}", node.id)); }
        node_ids.push(node.id);
        for cpu in &node.cpus {
            if cpus.contains(cpu) { return Err(format!("CPU {cpu} occurs in more than one node")); }
            cpus.push(*cpu);
        }
    }
    if workload.access_bytes.len() != workload.regions.len() || workload.access_bytes.iter().any(|r| r.len() != nodes.len()) {
        return Err("access_bytes must have one row per region and one column per topology node".into());
    }
    let mut ids = Vec::new();
    for w in &workload.workers {
        if w.id.is_empty() || ids.contains(&w.id) { return Err(format!("worker id is empty or duplicated: {}", w.id)); }
        ids.push(w.id.clone());
        if w.allowed_cpus.is_empty() || !w.allowed_cpus.iter().any(|c| cpus.contains(c)) { return Err(format!("worker {} has no allowed topology CPU", w.id)); }
        for cpu in &w.allowed_cpus { if !cpus.contains(cpu) { return Err(format!("worker {} references unknown CPU {cpu}", w.id)); } }
        if let Some(id) = w.preferred_node { if !node_ids.contains(&id) { return Err(format!("worker {} references unknown preferred node {id}", w.id)); } }
    }
    ids.clear();
    for (i, r) in workload.regions.iter().enumerate() {
        if r.id.is_empty() || ids.contains(&r.id) { return Err(format!("region id is empty or duplicated: {}", r.id)); }
        ids.push(r.id.clone());
        if let Some(id) = r.preferred_node { if !node_ids.contains(&id) { return Err(format!("region {} references unknown preferred node {id}", r.id)); } }
        let _ = i;
    }
    Ok(())
}

fn plan(input: Input) -> Result<Output, String> {
    validate(&input)?;
    let nodes = &input.topology.nodes;
    let workers = &input.workload.workers;
    let regions = &input.workload.regions;
    let access = &input.workload.access_bytes;
    let mut used = vec![0_u64; nodes.len()];
    let mut region_nodes = vec![0_usize; regions.len()];
    let mut region_output = Vec::new();
    let mut region_order: Vec<usize> = (0..regions.len()).collect();
    region_order.sort_by(|a,b| regions[*b].size_bytes.cmp(&regions[*a].size_bytes).then_with(|| regions[*a].id.cmp(&regions[*b].id)));
    for ri in region_order {
        let r = &regions[ri];
        let mut candidates: Vec<usize> = (0..nodes.len()).collect();
        candidates.sort_by(|a,b| {
            let score = |n: usize| match input.policy {
                Policy::LocalityFirst => (u64::MAX - access[ri][n], if r.preferred_node == Some(nodes[n].id) { 0 } else { 1 }, used[n]),
                Policy::CapacityConstrained => (if nodes[n].memory_bytes.saturating_sub(used[n]) >= r.size_bytes { 0 } else { 1 }, u64::MAX - access[ri][n], used[n]),
                Policy::Balanced => (used[n], u64::MAX - access[ri][n], if r.preferred_node == Some(nodes[n].id) { 0 } else { 1 }),
            };
            score(*a).cmp(&score(*b)).then_with(|| nodes[*a].id.cmp(&nodes[*b].id))
        });
        let ni = candidates[0];
        used[ni] = used[ni].saturating_add(r.size_bytes);
        region_nodes[ri] = ni;
        let reason = match input.policy {
            Policy::LocalityFirst => format!("highest access locality ({} bytes); preferred node is a tie-breaker", access[ri][ni]),
            Policy::CapacityConstrained => format!("selected by available capacity then access locality ({} bytes)", access[ri][ni]),
            Policy::Balanced => format!("selected least assigned memory then access locality ({} bytes)", access[ri][ni]),
        };
        region_output.push(RegionPlacement { region: r.id.clone(), node: nodes[ni].id, reason });
    }
    region_output.sort_by(|a,b| a.region.cmp(&b.region));

    let mut worker_out = Vec::new();
    let mut cpu_use: Vec<(usize, usize)> = Vec::new();
    let mut worker_order: Vec<usize> = (0..workers.len()).collect();
    worker_order.sort_by(|a,b| workers[*a].id.cmp(&workers[*b].id));
    for wi in worker_order {
        let w = &workers[wi];
        let mut candidates: Vec<(usize, usize)> = nodes.iter().enumerate().flat_map(|(ni,n)| n.cpus.iter().filter(|c| w.allowed_cpus.contains(c)).map(move |c| (ni,*c))).collect();
        candidates.sort_by(|(an,ac),(bn,bc)| {
            let count = |node: usize| cpu_use.iter().filter(|(n,_)| *n == node).count();
            let score = |node: usize| match input.policy {
                Policy::LocalityFirst => (if w.preferred_node == Some(nodes[node].id) { 0 } else { 1 }, count(node)),
                Policy::CapacityConstrained => (count(node), if w.preferred_node == Some(nodes[node].id) { 0 } else { 1 }),
                Policy::Balanced => (count(node), if w.preferred_node == Some(nodes[node].id) { 0 } else { 1 }),
            };
            score(*an).cmp(&score(*bn)).then_with(|| ac.cmp(bc))
        });
        let (ni, cpu) = candidates[0];
        cpu_use.push((ni,cpu));
        worker_out.push(WorkerPlacement { worker: w.id.clone(), node: nodes[ni].id, cpu, reason: match w.preferred_node {
            Some(id) if id == nodes[ni].id => "preferred node with allowed CPU".into(),
            _ => "allowed CPU selected by policy node balance and CPU id".into(),
        }});
    }
    worker_out.sort_by(|a,b| a.worker.cmp(&b.worker));
    let mut local = 0_u64;
    let mut remote = 0_u64;
    let mut total = 0_u64;
    for (ri, row) in access.iter().enumerate() {
        for (ni, bytes) in row.iter().enumerate() {
            total = total.saturating_add(*bytes);
            if ni == region_nodes[ri] { local = local.saturating_add(*bytes); } else { remote = remote.saturating_add(*bytes); }
        }
    }
    let violations = nodes.iter().enumerate().filter(|(i,n)| used[*i] > n.memory_bytes).map(|(i,n)| format!("node {} assigned {} bytes above capacity {} bytes", n.id, used[i], n.memory_bytes)).collect();
    Ok(Output { policy: input.policy, workers: worker_out, regions: region_output, cost: Cost { local_access_bytes: local, remote_access_bytes: remote, estimated_penalty_bytes: remote, total_access_bytes: total }, capacity_violations: violations })
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 { fail("usage: numa-placement-planner <input.json|->"); }
    let raw = if args[1] == "-" { use std::io::Read; let mut s=String::new(); if let Err(e)=std::io::stdin().read_to_string(&mut s) { fail(e); } s } else { fs::read_to_string(&args[1]).unwrap_or_else(|e| fail(e)) };
    let input: Input = serde_json::from_str(&raw).unwrap_or_else(|e| fail(e));
    match plan(input) { Ok(output) => println!("{}", serde_json::to_string_pretty(&output).expect("serialize")), Err(e) => fail(e) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(policy: Policy) -> Input {
        let policy = match policy { Policy::LocalityFirst => "locality_first", Policy::CapacityConstrained => "capacity_constrained", Policy::Balanced => "balanced" };
        serde_json::from_value(serde_json::json!({"topology":{"nodes":[{"id":0,"cpus":[0,1],"memory_bytes":100},{"id":1,"cpus":[2,3],"memory_bytes":100}]},"workload":{"workers":[{"id":"w0","allowed_cpus":[0,2],"preferred_node":0}],"regions":[{"id":"a","size_bytes":30},{"id":"b","size_bytes":30}],"access_bytes":[[100,0],[0,100]]},"policy":policy})).unwrap()
    }

    #[test]
    fn locality_is_deterministic_and_has_minimum_remote_cost() {
        let first = plan(fixture(Policy::LocalityFirst)).unwrap();
        let second = plan(fixture(Policy::LocalityFirst)).unwrap();
        let balanced = plan(fixture(Policy::Balanced)).unwrap();
        assert_eq!(serde_json::to_string(&first).unwrap(), serde_json::to_string(&second).unwrap());
        assert_eq!(first.cost.remote_access_bytes, 0);
        assert!(first.cost.remote_access_bytes <= balanced.cost.remote_access_bytes);
        assert!(first.capacity_violations.is_empty());
    }

    #[test]
    fn capacity_policy_reports_unavoidable_overflow() {
        let mut input = fixture(Policy::CapacityConstrained);
        input.topology.nodes[0].memory_bytes = 10;
        input.topology.nodes[1].memory_bytes = 10;
        let output = plan(input).unwrap();
        assert_eq!(output.capacity_violations.len(), 2);
    }
}
