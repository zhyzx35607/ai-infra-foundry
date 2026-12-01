use crate::schema::{CollectiveKind, Input};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub version: u32,
    pub operations: Vec<OperationReport>,
}
#[derive(Clone, Debug, Serialize)]
pub struct OperationReport {
    pub id: String,
    pub selected: Option<String>,
    pub candidates: Vec<Candidate>,
    pub diagnostics: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub algorithm: String,
    pub feasible: bool,
    pub latency_us: Option<f64>,
    pub bandwidth_us: Option<f64>,
    pub total_us: Option<f64>,
    pub link_loads: Vec<LinkLoad>,
    pub diagnostic: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct LinkLoad {
    pub from: String,
    pub to: String,
    pub bytes: u64,
}

#[derive(Clone, Copy)]
struct State {
    cost: f64,
    node: usize,
}
impl PartialEq for State {
    fn eq(&self, o: &Self) -> bool {
        self.cost.to_bits() == o.cost.to_bits() && self.node == o.node
    }
}
impl Eq for State {}
impl PartialOrd for State {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for State {
    fn cmp(&self, o: &Self) -> Ordering {
        o.cost
            .total_cmp(&self.cost)
            .then_with(|| o.node.cmp(&self.node))
    }
}

pub fn plan(input: &Input) -> Report {
    let ids: Vec<String> = input
        .topology
        .devices
        .iter()
        .map(|d| d.id.clone())
        .collect();
    let index: HashMap<String, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), i))
        .collect();
    let mut operations = Vec::new();
    for op in &input.operations {
        let mut diagnostics = Vec::new();
        let mut participants = op.participants.clone();
        participants.sort();
        participants.dedup();
        if participants.len() < 2 {
            diagnostics.push("collective requires at least two distinct participants".into());
        }
        for p in &participants {
            if !index.contains_key(p) {
                diagnostics.push(format!("unknown participant device: {p}"));
            }
        }
        let mut candidates = Vec::new();
        if diagnostics.is_empty() {
            for algorithm in ["ring", "tree"] {
                candidates.push(evaluate(
                    input,
                    &index,
                    &participants,
                    op.tensor_bytes,
                    &op.kind,
                    algorithm,
                ));
            }
        }
        let selected = candidates
            .iter()
            .filter(|c| c.feasible)
            .min_by(|a, b| {
                a.total_us
                    .unwrap()
                    .total_cmp(&b.total_us.unwrap())
                    .then(a.algorithm.cmp(&b.algorithm))
            })
            .map(|c| c.algorithm.clone());
        if selected.is_none() && diagnostics.is_empty() {
            diagnostics.push(
                "no feasible collective route; topology is disconnected or has invalid links"
                    .into(),
            );
        }
        operations.push(OperationReport {
            id: op.id.clone(),
            selected,
            candidates,
            diagnostics,
        });
    }
    Report {
        version: input.version,
        operations,
    }
}

fn evaluate(
    input: &Input,
    index: &HashMap<String, usize>,
    participants: &[String],
    bytes: u64,
    kind: &CollectiveKind,
    algorithm: &str,
) -> Candidate {
    let n = participants.len();
    let (rounds, payload_factor): (usize, f64) = match (algorithm, kind) {
        ("ring", CollectiveKind::AllReduce) => (2 * (n - 1), 1.0 / n as f64),
        ("ring", CollectiveKind::AllGather) => (n - 1, 1.0),
        ("ring", CollectiveKind::ReduceScatter) => (n - 1, 1.0 / n as f64),
        ("tree", CollectiveKind::AllReduce) => {
            (2 * ((usize::BITS - (n - 1).leading_zeros()) as usize), 1.0)
        }
        ("tree", CollectiveKind::AllGather) => {
            ((usize::BITS - (n - 1).leading_zeros()) as usize, 1.0)
        }
        _ => ((usize::BITS - (n - 1).leading_zeros()) as usize, 1.0),
    };
    let mut loads: BTreeMap<(usize, usize), u64> = BTreeMap::new();
    let mut latency = 0.0;
    let mut bw = 0.0;
    let mut diagnostic = None;
    if algorithm == "ring" {
        for i in 0..n {
            let a = index[&participants[i]];
            let b = index[&participants[(i + 1) % n]];
            if let Some(path) = shortest_path(input, a, b) {
                for e in path {
                    let edge = &input.topology.links[e];
                    let amount = ((bytes as f64 * payload_factor).ceil() as u64).max(1);
                    {
                        let slot = loads
                            .entry((index[&edge.from], index[&edge.to]))
                            .or_default();
                        *slot = slot.saturating_add(amount.saturating_mul(rounds as u64));
                    }
                }
            } else {
                diagnostic = Some(format!(
                    "no route between {} and {}",
                    participants[i],
                    participants[(i + 1) % n]
                ));
                break;
            }
        }
    } else {
        let root = index[&participants[0]];
        for i in 1..n {
            let child = index[&participants[i]];
            let parent = index[&participants[(i - 1) / 2]];
            for (a, b) in [(child, parent), (parent, child)] {
                if let Some(path) = shortest_path(input, a, b) {
                    for e in path {
                        let edge = &input.topology.links[e];
                        let amount = bytes.saturating_mul(rounds as u64);
                        {
                            let slot = loads
                                .entry((index[&edge.from], index[&edge.to]))
                                .or_default();
                            *slot = slot.saturating_add(amount);
                        }
                    }
                } else {
                    diagnostic = Some(format!(
                        "no tree route between {} and {}",
                        participants[(i - 1) / 2],
                        participants[i]
                    ));
                    break;
                }
            }
            if diagnostic.is_some() {
                break;
            }
        }
        let _ = root;
    }
    let mut out = Vec::new();
    for ((a, b), load) in loads {
        let link = input
            .topology
            .links
            .iter()
            .find(|l| index[&l.from] == a && index[&l.to] == b)
            .unwrap();
        latency += link.latency_us * rounds as f64;
        bw += load as f64 / link.bandwidth_bytes_per_sec * 1e6;
        out.push(LinkLoad {
            from: idsafe(input, a),
            to: idsafe(input, b),
            bytes: load,
        });
    }
    out.sort_by(|a, b| a.from.cmp(&b.from).then(a.to.cmp(&b.to)));
    Candidate {
        algorithm: algorithm.into(),
        feasible: diagnostic.is_none(),
        latency_us: diagnostic.is_none().then_some(latency),
        bandwidth_us: diagnostic.is_none().then_some(bw),
        total_us: diagnostic.is_none().then_some(latency + bw),
        link_loads: out,
        diagnostic,
    }
}
fn idsafe(input: &Input, i: usize) -> String {
    input.topology.devices[i].id.clone()
}
fn shortest_path(input: &Input, source: usize, target: usize) -> Option<Vec<usize>> {
    let ids: HashMap<&str, usize> = input
        .topology
        .devices
        .iter()
        .enumerate()
        .map(|(i, d)| (d.id.as_str(), i))
        .collect();
    let mut dist = vec![f64::INFINITY; ids.len()];
    let mut prev = vec![None; ids.len()];
    let mut heap = BinaryHeap::new();
    dist[source] = 0.0;
    heap.push(State {
        cost: 0.0,
        node: source,
    });
    while let Some(State { cost, node }) = heap.pop() {
        if cost > dist[node] {
            continue;
        }
        if node == target {
            break;
        }
        for (ei, l) in input.topology.links.iter().enumerate() {
            if !l.bandwidth_bytes_per_sec.is_finite()
                || l.bandwidth_bytes_per_sec <= 0.0
                || !l.latency_us.is_finite()
                || l.latency_us < 0.0
            {
                continue;
            }
            let (Some(&from), Some(&next)) = (ids.get(l.from.as_str()), ids.get(l.to.as_str()))
            else {
                continue;
            };
            if from != node {
                continue;
            }
            let c = cost + l.latency_us + 1.0 / l.bandwidth_bytes_per_sec * 1e6;
            if c < dist[next] {
                dist[next] = c;
                prev[next] = Some((node, ei));
                heap.push(State {
                    cost: c,
                    node: next,
                });
            }
        }
    }
    if !dist[target].is_finite() {
        return None;
    }
    let mut path = Vec::new();
    let mut cur = target;
    while cur != source {
        let (p, e) = prev[cur]?;
        path.push(e);
        cur = p;
    }
    path.reverse();
    Some(path)
}
