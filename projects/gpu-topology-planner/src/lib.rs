use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Topology {
    pub schema_version: u32,
    pub devices: Vec<Device>,
    pub numa_nodes: Vec<NumaNode>,
    pub links: Vec<Link>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub numa_node: String,
    pub memory_bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NumaNode {
    pub id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub source: String,
    pub target: String,
    pub bandwidth_bytes_per_sec: u64,
    #[serde(default)]
    pub latency_ns: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub schema_version: u32,
    pub shards: Vec<Shard>,
    pub edges: Vec<Edge>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shard {
    pub id: String,
    pub memory_bytes: u64,
    #[serde(default)]
    pub allowed_devices: Option<Vec<String>>,
    #[serde(default)]
    pub required_numa_node: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Edge {
    pub source: String,
    pub target: String,
    pub bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Weights {
    pub communication: f64,
    pub imbalance: f64,
    pub locality: f64,
}
impl Default for Weights {
    fn default() -> Self {
        Self {
            communication: 1.0,
            imbalance: 0.0,
            locality: 0.0,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub schema_version: u32,
    pub assignment: BTreeMap<String, String>,
    pub objective: f64,
    pub communication_cost: f64,
    pub imbalance_cost: f64,
    pub locality_cost: f64,
    pub edge_costs: Vec<EdgeCost>,
    pub diagnostics: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EdgeCost {
    pub source: String,
    pub target: String,
    pub bytes: u64,
    pub source_device: String,
    pub target_device: String,
    pub bandwidth_bytes_per_sec: u64,
    pub estimated_seconds: f64,
}

fn validate(t: &Topology, w: &Workload) -> Result<(), String> {
    if t.schema_version != 1 || w.schema_version != 1 {
        return Err("schema_version must be 1 for topology and workload".into());
    }
    let nodes: BTreeSet<_> = t.numa_nodes.iter().map(|n| n.id.as_str()).collect();
    if nodes.len() != t.numa_nodes.len() || nodes.contains("") {
        return Err("NUMA node ids must be non-empty and unique".into());
    }
    let mut dev = BTreeMap::new();
    for d in &t.devices {
        if d.id.is_empty() || dev.insert(d.id.as_str(), d).is_some() {
            return Err("device ids must be non-empty and unique".into());
        }
        if !nodes.contains(d.numa_node.as_str()) {
            return Err(format!(
                "device {} refers to unknown NUMA node {}",
                d.id, d.numa_node
            ));
        }
        if d.memory_bytes == 0 {
            return Err(format!("device {} memory_bytes must be positive", d.id));
        }
    }
    if t.devices.is_empty() {
        return Err("topology must contain at least one device".into());
    }
    let mut links = BTreeSet::new();
    for l in &t.links {
        if !dev.contains_key(l.source.as_str())
            || !dev.contains_key(l.target.as_str())
            || l.source == l.target
            || l.bandwidth_bytes_per_sec == 0
            || !links.insert((l.source.as_str(), l.target.as_str()))
        {
            return Err(
                "links must have unique distinct known endpoints and positive bandwidth".into(),
            );
        }
    }
    let mut shards = BTreeSet::new();
    for s in &w.shards {
        if s.id.is_empty() || !shards.insert(s.id.as_str()) {
            return Err("shard ids must be non-empty and unique".into());
        }
        if s.memory_bytes == 0 {
            return Err(format!("shard {} memory_bytes must be positive", s.id));
        }
        if let Some(n) = &s.required_numa_node {
            if !nodes.contains(n.as_str()) {
                return Err(format!("shard {} requires unknown NUMA node {}", s.id, n));
            }
        }
        if let Some(ds) = &s.allowed_devices {
            if ds.is_empty() || ds.iter().any(|d| !dev.contains_key(d.as_str())) {
                return Err(format!(
                    "shard {} allowed_devices must name known devices",
                    s.id
                ));
            }
        }
    }
    for e in &w.edges {
        if !shards.contains(e.source.as_str())
            || !shards.contains(e.target.as_str())
            || e.source == e.target
        {
            return Err("edge endpoints must name distinct known shards".into());
        }
    }
    Ok(())
}
fn path(t: &Topology, a: &str, b: &str) -> (u64, u64) {
    if a == b {
        return (u64::MAX, 0);
    }
    let mut best = (0, u64::MAX);
    for l in &t.links {
        if ((l.source == a && l.target == b) || (l.source == b && l.target == a))
            && l.bandwidth_bytes_per_sec > best.0
        {
            best = (l.bandwidth_bytes_per_sec, l.latency_ns)
        }
    }
    if best.0 > 0 {
        return best;
    }
    let da = t.devices.iter().find(|d| d.id == a).unwrap();
    let db = t.devices.iter().find(|d| d.id == b).unwrap();
    if da.numa_node == db.numa_node {
        (250_000_000_000, 0)
    } else {
        (25_000_000_000, 0)
    }
}
fn edge_cost(t: &Topology, e: &Edge, a: &str, b: &str) -> EdgeCost {
    let (bw, lat) = path(t, a, b);
    let seconds = if a == b {
        0.0
    } else {
        e.bytes as f64 / bw as f64 + lat as f64 / 1e9
    };
    EdgeCost {
        source: e.source.clone(),
        target: e.target.clone(),
        bytes: e.bytes,
        source_device: a.into(),
        target_device: b.into(),
        bandwidth_bytes_per_sec: bw,
        estimated_seconds: seconds,
    }
}
pub fn plan(t: &Topology, w: &Workload, weights: &Weights) -> Result<Plan, String> {
    validate(t, w)?;
    if [weights.communication, weights.imbalance, weights.locality]
        .iter()
        .any(|x| !x.is_finite() || *x < 0.0)
    {
        return Err("objective weights must be finite and non-negative".into());
    }
    let mut shards = w.shards.clone();
    shards.sort_by(|a, b| b.memory_bytes.cmp(&a.memory_bytes).then(a.id.cmp(&b.id)));
    let mut order = t.devices.clone();
    order.sort_by(|a, b| a.id.cmp(&b.id));
    let mut used = vec![0u64; order.len()];
    let mut map = BTreeMap::new();
    let mut best: Option<(f64, Vec<usize>, f64, f64, f64)> = None;
    let mut nodes = 0usize;
    let mut cap_failure = BTreeSet::new();
    #[allow(clippy::too_many_arguments)]
    fn rec(
        i: usize,
        sh: &[Shard],
        dev: &[Device],
        t: &Topology,
        w: &Workload,
        weights: &Weights,
        used: &mut [u64],
        asgn: &mut Vec<usize>,
        best: &mut Option<(f64, Vec<usize>, f64, f64, f64)>,
        nodes: &mut usize,
        cap: &mut BTreeSet<String>,
    ) {
        if i == sh.len() {
            *nodes += 1;
            let mut comm = 0.;
            for e in &w.edges {
                let si = sh.iter().position(|s| s.id == e.source).unwrap();
                let ti = sh.iter().position(|s| s.id == e.target).unwrap();
                comm += edge_cost(t, e, &dev[asgn[si]].id, &dev[asgn[ti]].id).estimated_seconds;
            }
            let max = *used.iter().max().unwrap_or(&0) as f64;
            let min = *used.iter().min().unwrap_or(&0) as f64;
            let imb = if max == 0. { 0. } else { (max - min) / max };
            let loc = asgn
                .iter()
                .enumerate()
                .filter(|(j, d)| {
                    sh[*j]
                        .required_numa_node
                        .as_ref()
                        .is_none_or(|n| n != &dev[**d].numa_node)
                })
                .count() as f64;
            let score =
                weights.communication * comm + weights.imbalance * imb + weights.locality * loc;
            let replace = best.as_ref().is_none_or(|(bs, ba, ..)| {
                score < *bs - 1e-15 || ((score - *bs).abs() <= 1e-15 && &*asgn < ba)
            });
            if replace {
                *best = Some((score, asgn.clone(), comm, imb, loc));
            }
            return;
        }
        for d in 0..dev.len() {
            if sh[i]
                .allowed_devices
                .as_ref()
                .is_some_and(|x| !x.contains(&dev[d].id))
                || sh[i]
                    .required_numa_node
                    .as_ref()
                    .is_some_and(|n| n != &dev[d].numa_node)
            {
                continue;
            }
            if used[d].saturating_add(sh[i].memory_bytes) > dev[d].memory_bytes {
                cap.insert(format!(
                    "shard {} needs {} bytes; device {} has {} bytes free",
                    sh[i].id,
                    sh[i].memory_bytes,
                    dev[d].id,
                    dev[d].memory_bytes.saturating_sub(used[d])
                ));
                continue;
            }
            used[d] += sh[i].memory_bytes;
            asgn.push(d);
            rec(i + 1, sh, dev, t, w, weights, used, asgn, best, nodes, cap);
            asgn.pop();
            used[d] -= sh[i].memory_bytes;
        }
    }
    rec(
        0,
        &shards,
        &order,
        t,
        w,
        weights,
        &mut used,
        &mut Vec::new(),
        &mut best,
        &mut nodes,
        &mut cap_failure,
    );
    let Some((objective, assignment, communication_cost, imbalance_cost, locality_cost)) = best
    else {
        let mut ds = cap_failure.into_iter().collect::<Vec<_>>();
        if ds.is_empty() {
            ds.push("no device satisfies shard placement constraints".into())
        }
        return Err(format!("infeasible placement: {}", ds.join("; ")));
    };
    for (i, s) in shards.iter().enumerate() {
        map.insert(s.id.clone(), order[assignment[i]].id.clone());
    }
    let edge_costs = w
        .edges
        .iter()
        .map(|e| edge_cost(t, e, &map[&e.source], &map[&e.target]))
        .collect();
    Ok(Plan{schema_version:1,assignment:map,objective,communication_cost,imbalance_cost,locality_cost,edge_costs,diagnostics:vec![format!("evaluated {nodes} feasible assignments; objective is weighted sum of communication seconds, normalized memory imbalance, and locality violations")]})
}
