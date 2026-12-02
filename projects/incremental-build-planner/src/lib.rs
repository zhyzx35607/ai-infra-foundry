use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

pub const MAX_NODES: usize = 100_000;
pub const MAX_EDGES: usize = 500_000;
pub const MAX_CHANGES: usize = 100_000;

#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    pub graph: Graph,
    pub changes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub dependencies: Vec<Dependency>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Node {
    pub id: String,
    #[serde(default)]
    pub kind: NodeKind,
    #[serde(default)]
    pub outputs: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    #[default]
    Source,
    Target,
    Generated,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Dependency {
    pub from: String,
    pub to: String,
    pub kind: DependencyKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum DependencyKind {
    Source,
    Generated,
    Configuration,
    OrderOnly,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Plan {
    pub affected: Vec<Affected>,
    pub layers: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Affected {
    pub target: String,
    pub paths: Vec<Vec<PathStep>>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct PathStep {
    pub node: String,
    pub via: Option<DependencyKind>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlannerError {
    Limit(String),
    Invalid(String),
    Cycle(Vec<String>),
}

impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(message) | Self::Invalid(message) => f.write_str(message),
            Self::Cycle(nodes) => write!(f, "dependency cycle: {}", nodes.join(" -> ")),
        }
    }
}

impl std::error::Error for PlannerError {}

pub fn plan(request: &Request) -> Result<Plan, PlannerError> {
    let graph = &request.graph;
    if graph.nodes.len() > MAX_NODES || graph.dependencies.len() > MAX_EDGES || request.changes.len() > MAX_CHANGES {
        return Err(PlannerError::Limit("graph or change set exceeds configured bounds".into()));
    }
    let mut nodes = BTreeMap::new();
    let mut output_owners = BTreeMap::new();
    for node in &graph.nodes {
        if node.id.is_empty() || nodes.insert(node.id.as_str(), node).is_some() {
            return Err(PlannerError::Invalid(format!("empty or duplicate node id: {}", node.id)));
        }
        if node.kind != NodeKind::Generated && !node.outputs.is_empty() {
            return Err(PlannerError::Invalid(format!("only generated nodes may declare outputs: {}", node.id)));
        }
        for output in &node.outputs {
            if output.is_empty() || output_owners.insert(output.as_str(), node.id.as_str()).is_some() {
                return Err(PlannerError::Invalid(format!("empty or duplicate generated output: {output}")));
            }
        }
    }
    let mut outgoing: BTreeMap<&str, Vec<(&str, DependencyKind)>> = BTreeMap::new();
    let mut indegree: BTreeMap<&str, usize> = nodes.keys().map(|id| (*id, 0)).collect();
    let mut edges = BTreeSet::new();
    for edge in &graph.dependencies {
        let (Some(&from), Some(&to)) = (nodes.get(edge.from.as_str()), nodes.get(edge.to.as_str())) else {
            let missing = if !nodes.contains_key(edge.from.as_str()) { &edge.from } else { &edge.to };
            return Err(PlannerError::Invalid(format!("dependency references missing node: {missing}")));
        };
        if from.id == to.id || !edges.insert((edge.from.as_str(), edge.to.as_str(), edge.kind)) {
            return Err(PlannerError::Invalid(format!("self or duplicate dependency: {} -> {}", edge.from, edge.to)));
        }
        if edge.kind == DependencyKind::Generated && from.kind != NodeKind::Generated && to.kind != NodeKind::Generated {
            return Err(PlannerError::Invalid(format!("generated dependency must touch a generated node: {} -> {}", edge.from, edge.to)));
        }
        if from.kind == NodeKind::Generated && edge.kind != DependencyKind::Generated && edge.kind != DependencyKind::OrderOnly {
            return Err(PlannerError::Invalid(format!("generated node dependency requires generated or order_only kind: {}", edge.from)));
        }
        outgoing.entry(edge.from.as_str()).or_default().push((edge.to.as_str(), edge.kind));
        *indegree.get_mut(edge.to.as_str()).expect("validated node") += 1;
    }
    for destinations in outgoing.values_mut() { destinations.sort_unstable(); }

    let mut ready: BTreeSet<&str> = indegree.iter().filter_map(|(id, degree)| (*degree == 0).then_some(*id)).collect();
    let mut topological = Vec::with_capacity(nodes.len());
    let mut indegree_copy = indegree.clone();
    let mut layers = Vec::new();
    while !ready.is_empty() {
        let current: Vec<&str> = ready.iter().copied().collect();
        ready.clear();
        layers.push(current.iter().map(|id| (*id).to_owned()).collect());
        for id in current {
            topological.push(id);
            if let Some(destinations) = outgoing.get(id) {
                for (next, _) in destinations {
                    let degree = indegree_copy.get_mut(next).expect("validated node");
                    *degree -= 1;
                    if *degree == 0 { ready.insert(next); }
                }
            }
        }
    }
    if topological.len() != nodes.len() {
        return Err(PlannerError::Cycle(find_cycle(&nodes, &outgoing, &indegree_copy)));
    }

    let mut paths: BTreeMap<&str, BTreeSet<Vec<PathStep>>> = BTreeMap::new();
    for change in &request.changes {
        let Some(node) = nodes.get(change.as_str()) else {
            return Err(PlannerError::Invalid(format!("change references missing node: {change}")));
        };
        paths.entry(change).or_default().insert(vec![PathStep { node: node.id.clone(), via: None }]);
    }
    for id in topological {
        let Some(source_paths) = paths.get(id).cloned() else { continue };
        if let Some(destinations) = outgoing.get(id) {
            for (next, kind) in destinations {
                let dest_paths = paths.entry(next).or_default();
                for path in &source_paths {
                    let mut extended = path.clone();
                    extended.push(PathStep { node: (*next).to_owned(), via: Some(*kind) });
                    dest_paths.insert(extended);
                }
            }
        }
    }
    let affected_ids: BTreeSet<&str> = paths.keys().copied().filter(|id| nodes.get(id).is_some_and(|node| node.kind == NodeKind::Target || node.kind == NodeKind::Generated)).collect();
    let affected = affected_ids.iter().map(|id| Affected {
        target: (*id).to_owned(),
        paths: paths[id].iter().cloned().collect(),
    }).collect();
    let layers: Vec<Vec<String>> = layers.into_iter().map(|layer: Vec<String>| layer.into_iter().filter(|id| affected_ids.contains(id.as_str())).collect::<Vec<_>>()).filter(|layer| !layer.is_empty()).collect();
    Ok(Plan { affected, layers })
}

fn find_cycle<'a>(nodes: &BTreeMap<&'a str, &Node>, outgoing: &BTreeMap<&'a str, Vec<(&'a str, DependencyKind)>>, remaining: &BTreeMap<&'a str, usize>) -> Vec<String> {
    fn visit<'a>(id: &'a str, outgoing: &BTreeMap<&'a str, Vec<(&'a str, DependencyKind)>>, remaining: &BTreeMap<&'a str, usize>, state: &mut BTreeMap<&'a str, u8>, stack: &mut Vec<&'a str>) -> Option<Vec<String>> {
        state.insert(id, 1);
        stack.push(id);
        if let Some(edges) = outgoing.get(id) {
            for (next, _) in edges {
                if remaining.get(next).copied().unwrap_or(0) == 0 { continue; }
                match state.get(next).copied().unwrap_or(0) {
                    0 => if let Some(cycle) = visit(next, outgoing, remaining, state, stack) { return Some(cycle); },
                    1 => {
                        let start = stack.iter().position(|item| item == next).unwrap_or(0);
                        let mut cycle: Vec<String> = stack[start..].iter().map(|item| (*item).to_owned()).collect();
                        cycle.push((*next).to_owned());
                        return Some(cycle);
                    },
                    _ => (),
                }
            }
        }
        stack.pop();
        state.insert(id, 2);
        None
    }
    let mut state = BTreeMap::new();
    let mut stack = Vec::new();
    for id in nodes.keys().copied() {
        if remaining.get(id).copied().unwrap_or(0) > 0 && state.get(id).copied().unwrap_or(0) == 0 {
            if let Some(cycle) = visit(id, outgoing, remaining, &mut state, &mut stack) { return cycle; }
        }
    }
    VecDeque::<String>::new().into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, kind: NodeKind) -> Node { Node { id: id.into(), kind, outputs: Vec::new() } }
    fn edge(from: &str, to: &str, kind: DependencyKind) -> Dependency { Dependency { from: from.into(), to: to.into(), kind } }

    #[test]
    fn transitive_generated_invalidation_and_parallel_layers() {
        let request = Request { graph: Graph {
            nodes: vec![node("src", NodeKind::Source), node("cfg", NodeKind::Source), node("gen", NodeKind::Generated), node("app", NodeKind::Target), node("other", NodeKind::Target)],
            dependencies: vec![edge("src", "gen", DependencyKind::Generated), edge("gen", "app", DependencyKind::Generated), edge("cfg", "other", DependencyKind::Configuration)],
        }, changes: vec!["src".into(), "cfg".into()] };
        let result = plan(&request).unwrap();
        assert_eq!(result.affected.iter().map(|entry| entry.target.as_str()).collect::<Vec<_>>(), ["app", "gen", "other"]);
        assert_eq!(result.layers, vec![vec!["gen".to_owned(), "other".to_owned()], vec!["app".to_owned()]]);
        assert_eq!(result.affected.iter().find(|entry| entry.target == "app").unwrap().paths[0].len(), 3);
    }

    #[test]
    fn reports_stable_cycle_and_rejects_missing_nodes() {
        let cyclic = Request { graph: Graph { nodes: vec![node("a", NodeKind::Target), node("b", NodeKind::Target)], dependencies: vec![edge("a", "b", DependencyKind::Source), edge("b", "a", DependencyKind::Source)] }, changes: vec![] };
        assert_eq!(plan(&cyclic).unwrap_err(), PlannerError::Cycle(vec!["a".into(), "b".into(), "a".into()]));
        let missing = Request { graph: Graph { nodes: vec![node("a", NodeKind::Source)], dependencies: vec![edge("a", "x", DependencyKind::Source)] }, changes: vec![] };
        assert!(matches!(plan(&missing), Err(PlannerError::Invalid(_))));
    }

    #[test]
    fn seeded_dags_match_reachability_and_are_reproducible() {
        let mut seed = 624_u64;
        for _ in 0..40 {
            let count = 18;
            let mut nodes = Vec::new();
            for i in 0..count { nodes.push(node(&format!("n{i:02}"), if i < 3 { NodeKind::Source } else { NodeKind::Target })); }
            let mut dependencies = Vec::new();
            for from in 0..count { for to in from + 1..count { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1); if seed >> 61 == 0 { dependencies.push(edge(&format!("n{from:02}"), &format!("n{to:02}"), DependencyKind::Source)); } } }
            let changes = vec!["n00".into(), "n02".into()];
            let request = Request { graph: Graph { nodes, dependencies: dependencies.clone() }, changes: changes.clone() };
            let output = plan(&request).unwrap();
            let bytes = serde_json::to_vec(&output).unwrap();
            assert_eq!(bytes, serde_json::to_vec(&plan(&request).unwrap()).unwrap());
            let mut reachable: BTreeSet<String> = changes.iter().cloned().collect();
            loop { let before = reachable.len(); for edge in &dependencies { if reachable.contains(&edge.from) { reachable.insert(edge.to.clone()); } } if reachable.len() == before { break; } }
            let expected: BTreeSet<String> = reachable.into_iter().filter(|id| id.as_str() >= "n03").collect();
            let actual: BTreeSet<String> = output.affected.iter().map(|item| item.target.clone()).collect();
            assert_eq!(actual, expected);
        }
    }
}
