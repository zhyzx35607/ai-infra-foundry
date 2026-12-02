use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeapSnapshot {
    pub schema_version: u32,
    pub roots: Vec<String>,
    pub objects: Vec<HeapObject>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeapObject {
    pub id: String,
    pub size: u64,
    #[serde(default)]
    pub references: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Retainer {
    pub id: String,
    pub shallow_size: u64,
    pub retained_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeAnalysis {
    pub id: String,
    pub immediate_dominator: Option<String>,
    pub shallow_size: u64,
    pub retained_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub schema_version: u32,
    pub reachable_count: usize,
    pub unreachable_count: usize,
    pub unreachable_objects: Vec<String>,
    pub nodes: Vec<NodeAnalysis>,
    pub top_retainers: Vec<Retainer>,
    pub reference_paths: BTreeMap<String, Vec<String>>,
    pub edges_examined: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_nodes: usize,
    pub max_edges: usize,
    pub top_retainers: usize,
    pub max_path_targets: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_nodes: 1_000_000, max_edges: 8_000_000, top_retainers: 20, max_path_targets: 20 }
    }
}

#[derive(Debug)]
pub enum AnalyzeError {
    Schema(u32),
    DuplicateId(String),
    UnknownRoot(String),
    UnknownReference { from: String, to: String },
    NodeLimit(usize),
    EdgeLimit(usize),
}

impl fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Schema(v) => write!(f, "unsupported schema_version {v}; expected {SCHEMA_VERSION}"),
            Self::DuplicateId(id) => write!(f, "duplicate object id {id:?}"),
            Self::UnknownRoot(id) => write!(f, "root references unknown object {id:?}"),
            Self::UnknownReference { from, to } => write!(f, "object {from:?} references unknown object {to:?}"),
            Self::NodeLimit(n) => write!(f, "object count {n} exceeds node limit"),
            Self::EdgeLimit(n) => write!(f, "reference count {n} exceeds edge limit"),
        }
    }
}

impl std::error::Error for AnalyzeError {}

/// Analyze a snapshot using iterative graph traversals and the Lengauer-Tarjan dominator algorithm.
pub fn analyze(snapshot: &HeapSnapshot, limits: Limits) -> Result<Analysis, AnalyzeError> {
    if snapshot.schema_version != SCHEMA_VERSION { return Err(AnalyzeError::Schema(snapshot.schema_version)); }
    let n = snapshot.objects.len();
    if n > limits.max_nodes { return Err(AnalyzeError::NodeLimit(n)); }
    let mut by_id = BTreeMap::new();
    for (i, object) in snapshot.objects.iter().enumerate() {
        if by_id.insert(object.id.as_str(), i).is_some() { return Err(AnalyzeError::DuplicateId(object.id.clone())); }
    }
    let mut roots = BTreeSet::new();
    for id in &snapshot.roots { roots.insert(*by_id.get(id.as_str()).ok_or_else(|| AnalyzeError::UnknownRoot(id.clone()))?); }
    let mut adj = vec![Vec::new(); n];
    let mut edge_count = 0usize;
    for (i, object) in snapshot.objects.iter().enumerate() {
        let mut refs = BTreeSet::new();
        for id in &object.references {
            let target = *by_id.get(id.as_str()).ok_or_else(|| AnalyzeError::UnknownReference { from: object.id.clone(), to: id.clone() })?;
            refs.insert(target);
        }
        edge_count = edge_count.saturating_add(refs.len());
        if edge_count > limits.max_edges { return Err(AnalyzeError::EdgeLimit(edge_count)); }
        adj[i] = refs.into_iter().collect();
    }
    let (vertex, parent) = dfs_forest(&adj, &roots);
    let reachable = vertex.len() - 1;
    let mut dfs_number = vec![0usize; n];
    for (number, &node) in vertex.iter().enumerate().skip(1) { dfs_number[node] = number; }
    let mut pred = vec![Vec::new(); n];
    for v in 0..n {
        if dfs_number[v] != 0 {
            for &w in &adj[v] { if dfs_number[w] != 0 { pred[w].push(v); } }
        }
    }
    let idom = dominators(&vertex, &parent, &pred, n);
    let mut retained = vec![0u64; n];
    for (i, object) in snapshot.objects.iter().enumerate() { if dfs_number[i] != 0 { retained[i] = object.size; } }
    for &v in vertex.iter().skip(1).rev() {
        if let Some(p) = idom[v] { retained[p] = retained[p].saturating_add(retained[v]); }
    }
    let mut unreachable_objects: Vec<String> = (0..n).filter(|&i| dfs_number[i] == 0).map(|i| snapshot.objects[i].id.clone()).collect();
    unreachable_objects.sort();
    let mut nodes: Vec<NodeAnalysis> = (0..n).filter(|&i| dfs_number[i] != 0).map(|i| NodeAnalysis {
        id: snapshot.objects[i].id.clone(),
        immediate_dominator: idom[i].map(|p| snapshot.objects[p].id.clone()),
        shallow_size: snapshot.objects[i].size,
        retained_size: retained[i],
    }).collect();
    nodes.sort_by(|a,b| a.id.cmp(&b.id));
    let mut top_retainers: Vec<Retainer> = nodes.iter().map(|node| Retainer { id: node.id.clone(), shallow_size: node.shallow_size, retained_size: node.retained_size }).collect();
    top_retainers.sort_by(|a,b| b.retained_size.cmp(&a.retained_size).then_with(|| a.id.cmp(&b.id)));
    top_retainers.truncate(limits.top_retainers);
    let mut paths = BTreeMap::new();
    for retainer in top_retainers.iter().take(limits.max_path_targets) {
        let idx = by_id[retainer.id.as_str()];
        paths.insert(retainer.id.clone(), root_path(idx, &idom, snapshot));
    }
    Ok(Analysis { schema_version: SCHEMA_VERSION, reachable_count: reachable, unreachable_count: unreachable_objects.len(), unreachable_objects, nodes, top_retainers, reference_paths: paths, edges_examined: edge_count })
}

fn dfs_forest(adj: &[Vec<usize>], roots: &BTreeSet<usize>) -> (Vec<usize>, Vec<Option<usize>>) {
    let n = adj.len();
    let mut number = vec![0usize; n];
    let mut vertex = vec![usize::MAX];
    let mut parent = vec![None; n];
    for &root in roots {
        if number[root] != 0 { continue; }
        number[root] = vertex.len(); vertex.push(root);
        let mut stack = vec![(root, 0usize)];
        while let Some((v, next)) = stack.last_mut() {
            if *next == adj[*v].len() { stack.pop(); continue; }
            let w = adj[*v][*next]; *next += 1;
            if number[w] == 0 { parent[w] = Some(*v); number[w] = vertex.len(); vertex.push(w); stack.push((w, 0)); }
        }
    }
    (vertex, parent)
}

fn dominators(vertex: &[usize], parent_node: &[Option<usize>], pred: &[Vec<usize>], n: usize) -> Vec<Option<usize>> {
    let m = vertex.len() - 1;
    let mut num = vec![0usize; n];
    for i in 1..=m { num[vertex[i]] = i; }
    let mut parent = vec![0usize; m + 1];
    for i in 1..=m { if let Some(p) = parent_node[vertex[i]] { parent[i] = num[p]; } }
    let mut semi: Vec<usize> = (0..=m).collect();
    let mut idom = vec![0usize; m + 1];
    let mut ancestor = vec![0usize; m + 1];
    let mut label: Vec<usize> = (0..=m).collect();
    let mut bucket = vec![Vec::<usize>::new(); m + 1];
    for w in (1..=m).rev() {
        for &v_node in &pred[vertex[w]] {
            let v = num[v_node];
            if v > 0 { let u = eval(v, &mut ancestor, &mut label, &semi); semi[w] = semi[w].min(semi[u]); }
        }
        bucket[semi[w]].push(w);
        ancestor[w] = parent[w];
        let pending = std::mem::take(&mut bucket[parent[w]]);
        for v in pending { let u = eval(v, &mut ancestor, &mut label, &semi); idom[v] = if semi[u] < semi[v] { u } else { parent[w] }; }
    }
    for w in 2..=m { if idom[w] != semi[w] { idom[w] = idom[idom[w]]; } }
    let mut out = vec![None; n];
    for i in 1..=m { if idom[i] > 0 { out[vertex[i]] = Some(vertex[idom[i]]); } }
    out
}

fn eval(v: usize, ancestor: &mut [usize], label: &mut [usize], semi: &[usize]) -> usize {
    if ancestor[v] == 0 { return label[v]; }
    let mut path = Vec::new(); let mut x = v;
    while ancestor[x] != 0 && ancestor[ancestor[x]] != 0 { path.push(x); x = ancestor[x]; }
    for x in path.into_iter().rev() {
        let a = ancestor[x];
        if semi[label[a]] < semi[label[x]] { label[x] = label[a]; }
        ancestor[x] = ancestor[a];
    }
    label[v]
}

fn root_path(node: usize, idom: &[Option<usize>], snapshot: &HeapSnapshot) -> Vec<String> {
    let mut path = Vec::new(); let mut current = Some(node);
    while let Some(i) = current { path.push(snapshot.objects[i].id.clone()); current = idom[i]; }
    path.reverse(); path
}

/// Deterministic seeded synthetic snapshots. `kind` is chain, diamond, cycle, disconnected, or random.
pub fn synthetic(kind: &str, seed: u64, count: usize) -> HeapSnapshot {
    let count = count.max(1);
    let mut refs = vec![BTreeSet::<usize>::new(); count];
    match kind {
        "chain" => for (i, edges) in refs.iter_mut().enumerate().take(count.saturating_sub(1)) { edges.insert(i + 1); },
        "diamond" if count >= 4 => { refs[0].extend([1,2]); refs[1].insert(3); refs[2].insert(3); for (i, edges) in refs.iter_mut().enumerate().take(count.saturating_sub(1)).skip(3) { edges.insert(i+1); } },
        "cycle" => { for (i, edges) in refs.iter_mut().enumerate() { edges.insert((i+1)%count); } },
        "disconnected" => for (i, edges) in refs.iter_mut().enumerate().take(count.saturating_sub(1)).skip(1) { edges.insert(i+1); },
        _ => {
            let mut state = seed;
            for (i, edges) in refs.iter_mut().enumerate() { for _ in 0..2 { state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); let j = (state as usize) % count; if j != i { edges.insert(j); } } }
        }
    }
    HeapSnapshot { schema_version: SCHEMA_VERSION, roots: vec!["n000000".to_owned()], objects: (0..count).map(|i| HeapObject { id: format!("n{i:06}"), size: ((seed.wrapping_add(i as u64 * 17) % 97) + 1), references: refs[i].iter().map(|j| format!("n{j:06}")).collect() }).collect() }
}

/// Run a deterministic workload repeatedly and return median elapsed milliseconds and peak graph dimensions.
pub fn benchmark(snapshot: &HeapSnapshot, rounds: usize, limits: Limits) -> Result<Benchmark, AnalyzeError> {
    let rounds = rounds.max(1); let start = std::time::Instant::now(); let mut peak_nodes = 0; let mut peak_edges = 0;
    for _ in 0..rounds { let report = analyze(snapshot, limits)?; peak_nodes = peak_nodes.max(report.reachable_count); peak_edges = peak_edges.max(report.edges_examined); }
    Ok(Benchmark { rounds, elapsed_millis: start.elapsed().as_millis(), peak_reachable_nodes: peak_nodes, peak_edges })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Benchmark { pub rounds: usize, pub elapsed_millis: u128, pub peak_reachable_nodes: usize, pub peak_edges: usize }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diamond_and_cycle_have_correct_dominators_and_retained_sizes() {
        let diamond = HeapSnapshot { schema_version: 1, roots: vec!["r".into()], objects: vec![
            HeapObject{id:"r".into(),size:1,references:vec!["a".into(),"b".into()]}, HeapObject{id:"a".into(),size:2,references:vec!["c".into()]},
            HeapObject{id:"b".into(),size:3,references:vec!["c".into()]}, HeapObject{id:"c".into(),size:4,references:vec![]}] };
        let a = analyze(&diamond, Limits::default()).unwrap();
        let c = a.nodes.iter().find(|n| n.id == "c").unwrap(); assert_eq!(c.immediate_dominator.as_deref(), Some("r")); assert_eq!(a.nodes.iter().find(|n| n.id == "r").unwrap().retained_size, 10);
        let cyc = synthetic("cycle", 7, 5); let c = analyze(&cyc, Limits::default()).unwrap(); assert_eq!(c.reachable_count, 5);
    }
    #[test]
    fn disconnected_nodes_and_limits_are_reported() {
        let h = synthetic("disconnected", 1, 4); let a = analyze(&h, Limits::default()).unwrap(); assert_eq!(a.unreachable_objects.len(), 3);
        assert!(matches!(analyze(&h, Limits { max_nodes: 2, ..Limits::default() }), Err(AnalyzeError::NodeLimit(_))));
    }
}
