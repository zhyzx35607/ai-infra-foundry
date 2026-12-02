use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const GRAPH_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    F32,
    F16,
    I8,
    I32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Contiguous,
    ChannelsLast,
    Strided,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OpType {
    Input,
    Relu,
    Add,
    Multiply,
    Matmul,
    Cast,
    Identity,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tensor {
    pub shape: Vec<usize>,
    pub dtype: DType,
    pub layout: Layout,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub op: OpType,
    pub inputs: Vec<String>,
    pub output: Tensor,
    #[serde(default)]
    pub side_effect: bool,
    #[serde(default)]
    pub externally_visible: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Graph {
    pub version: u32,
    pub nodes: Vec<Node>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Weights {
    pub compute: f64,
    pub intermediate_memory: f64,
}
impl Default for Weights {
    fn default() -> Self {
        Self {
            compute: 1.0,
            intermediate_memory: 1.0,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Region {
    pub nodes: Vec<String>,
    pub launch_savings: usize,
    pub intermediate_bytes_saved: u64,
    pub score: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rejection {
    pub producer: String,
    pub consumer: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub regions: Vec<Region>,
    pub rejections: Vec<Rejection>,
    pub total_launch_savings: usize,
    pub total_intermediate_bytes_saved: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub struct PlannerError(pub String);
impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlannerError {}

impl Graph {
    pub fn parse_json(text: &str) -> Result<Self, PlannerError> {
        let graph: Self = serde_json::from_str(text)
            .map_err(|e| PlannerError(format!("invalid graph JSON: {e}")))?;
        graph.validate()?;
        Ok(graph)
    }
    pub fn validate(&self) -> Result<(), PlannerError> {
        if self.version != GRAPH_VERSION {
            return Err(PlannerError(format!(
                "unsupported graph version {}",
                self.version
            )));
        }
        let mut by_id = BTreeMap::new();
        for node in &self.nodes {
            if node.id.is_empty() || by_id.insert(node.id.as_str(), node).is_some() {
                return Err(PlannerError(format!(
                    "empty or duplicate node id '{}': ids must be unique",
                    node.id
                )));
            }
            if node.output.shape.is_empty() || node.output.shape.contains(&0) {
                return Err(PlannerError(format!(
                    "node '{}' has invalid tensor shape",
                    node.id
                )));
            }
            let expected = match node.op {
                OpType::Input => 0,
                OpType::Relu | OpType::Cast | OpType::Identity => 1,
                OpType::Add | OpType::Multiply | OpType::Matmul => 2,
            };
            if node.inputs.len() != expected {
                return Err(PlannerError(format!(
                    "node '{}' expects {expected} inputs",
                    node.id
                )));
            }
        }
        for node in &self.nodes {
            for input in &node.inputs {
                if !by_id.contains_key(input.as_str()) {
                    return Err(PlannerError(format!(
                        "node '{}' references missing input '{input}'",
                        node.id
                    )));
                }
            }
        }
        let mut marks = BTreeMap::<&str, u8>::new();
        fn visit<'a>(
            id: &'a str,
            by_id: &BTreeMap<&'a str, &'a Node>,
            marks: &mut BTreeMap<&'a str, u8>,
        ) -> Result<(), PlannerError> {
            match marks.get(id).copied().unwrap_or(0) {
                1 => return Err(PlannerError(format!("dependency cycle at '{id}'"))),
                2 => return Ok(()),
                _ => {}
            }
            marks.insert(id, 1);
            for input in &by_id[id].inputs {
                visit(input, by_id, marks)?;
            }
            marks.insert(id, 2);
            Ok(())
        }
        for id in by_id.keys() {
            visit(id, &by_id, &mut marks)?;
        }
        for node in &self.nodes {
            for input in &node.inputs {
                let source = by_id[input.as_str()];
                if node.output.shape != source.output.shape {
                    return Err(PlannerError(format!(
                        "shape mismatch on edge {input} -> {}",
                        node.id
                    )));
                }
            }
        }
        Ok(())
    }
}

fn bytes(tensor: &Tensor) -> u64 {
    let elements = tensor
        .shape
        .iter()
        .try_fold(1_u64, |acc, dim| acc.checked_mul(*dim as u64))
        .unwrap_or(u64::MAX);
    let width = match tensor.dtype {
        DType::F16 => 2,
        DType::I8 => 1,
        DType::F32 | DType::I32 => 4,
    };
    elements.saturating_mul(width)
}
fn fusible(a: &Node, b: &Node) -> Result<(), &'static str> {
    if a.side_effect || b.side_effect {
        return Err("side-effecting operator");
    }
    if a.externally_visible || b.externally_visible {
        return Err("externally visible intermediate");
    }
    if a.output.dtype != b.output.dtype {
        return Err("dtype conversion boundary");
    }
    if a.output.layout != b.output.layout {
        return Err("layout conversion boundary");
    }
    if matches!(a.op, OpType::Input) || matches!(b.op, OpType::Input) {
        return Err("input boundary");
    }
    Ok(())
}
pub fn plan(graph: &Graph, weights: &Weights) -> Result<Plan, PlannerError> {
    graph.validate()?;
    if !weights.compute.is_finite()
        || !weights.intermediate_memory.is_finite()
        || weights.compute < 0.0
        || weights.intermediate_memory < 0.0
    {
        return Err(PlannerError(
            "weights must be finite and non-negative".into(),
        ));
    }
    let by_id: BTreeMap<&str, &Node> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut consumers = BTreeMap::<&str, Vec<&Node>>::new();
    for node in &graph.nodes {
        for input in &node.inputs {
            consumers.entry(input).or_default().push(node);
        }
    }
    let mut edges = Vec::new();
    let mut rejections = Vec::new();
    for node in &graph.nodes {
        for input in &node.inputs {
            let producer = by_id[input.as_str()];
            let edge = if consumers.get(input.as_str()).map_or(0, Vec::len) != 1 {
                Err("branched intermediate")
            } else {
                fusible(producer, node)
            };
            match edge {
                Ok(()) => edges.push((producer.id.as_str(), node.id.as_str())),
                Err(reason) => rejections.push(Rejection {
                    producer: producer.id.clone(),
                    consumer: node.id.clone(),
                    reason: reason.into(),
                }),
            }
        }
    }
    let mut adjacency = BTreeMap::<&str, &str>::new();
    for (a, b) in edges {
        adjacency.insert(a, b);
    }
    let mut visited = BTreeSet::<String>::new();
    let mut regions = Vec::new();
    for node in &graph.nodes {
        if visited.contains(&node.id) || !adjacency.contains_key(node.id.as_str()) {
            continue;
        }
        let mut ids = vec![node.id.as_str()];
        let mut current = node.id.as_str();
        while let Some(next) = adjacency.get(current).copied() {
            ids.push(next);
            current = next;
        }
        for id in &ids {
            visited.insert((*id).to_string());
        }
        let saved = ids
            .iter()
            .take(ids.len() - 1)
            .map(|id| bytes(&by_id[id].output))
            .sum::<u64>();
        let score =
            weights.compute * (ids.len() - 1) as f64 + weights.intermediate_memory * saved as f64;
        regions.push(Region {
            nodes: ids.iter().map(|id| (*id).to_string()).collect(),
            launch_savings: ids.len() - 1,
            intermediate_bytes_saved: saved,
            score,
        });
    }
    regions.sort_by(|a, b| a.nodes[0].cmp(&b.nodes[0]));
    rejections.sort_by(|a, b| {
        (&a.producer, &a.consumer, &a.reason).cmp(&(&b.producer, &b.consumer, &b.reason))
    });
    let total_launch_savings = regions.iter().map(|r| r.launch_savings).sum();
    let total_intermediate_bytes_saved = regions.iter().map(|r| r.intermediate_bytes_saved).sum();
    Ok(Plan {
        regions,
        rejections,
        total_launch_savings,
        total_intermediate_bytes_saved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t() -> Tensor {
        Tensor {
            shape: vec![1, 16],
            dtype: DType::F32,
            layout: Layout::Contiguous,
        }
    }
    fn node(id: &str, op: OpType, inputs: &[&str]) -> Node {
        Node {
            id: id.into(),
            op,
            inputs: inputs.iter().map(|s| s.to_string()).collect(),
            output: t(),
            side_effect: false,
            externally_visible: false,
        }
    }
    #[test]
    fn linear_fuses_and_branch_is_reported_deterministically() {
        let graph = Graph {
            version: 1,
            nodes: vec![
                node("x", OpType::Input, &[]),
                node("a", OpType::Relu, &["x"]),
                node("b", OpType::Identity, &["a"]),
            ],
        };
        let p1 = plan(&graph, &Weights::default()).unwrap();
        let p2 = plan(&graph, &Weights::default()).unwrap();
        assert_eq!(p1, p2);
        assert_eq!(p1.regions[0].nodes, vec!["a", "b"]);
        assert_eq!(p1.total_launch_savings, 1);
        let branch = Graph {
            version: 1,
            nodes: vec![
                node("x", OpType::Input, &[]),
                node("a", OpType::Relu, &["x"]),
                node("b", OpType::Identity, &["a"]),
                node("c", OpType::Identity, &["a"]),
            ],
        };
        let p = plan(&branch, &Weights::default()).unwrap();
        assert!(p
            .rejections
            .iter()
            .any(|r| r.reason == "branched intermediate"));
    }
    #[test]
    fn rejects_cycles_and_dtype_edges() {
        let cycle = Graph {
            version: 1,
            nodes: vec![
                node("a", OpType::Identity, &["b"]),
                node("b", OpType::Identity, &["a"]),
            ],
        };
        assert!(cycle.validate().unwrap_err().0.contains("cycle"));
        let mut g = Graph {
            version: 1,
            nodes: vec![
                node("x", OpType::Input, &[]),
                node("a", OpType::Cast, &["x"]),
            ],
        };
        g.nodes[1].output.dtype = DType::F16;
        assert!(plan(&g, &Weights::default())
            .unwrap()
            .rejections
            .iter()
            .any(|r| r.reason == "dtype conversion boundary"));
    }
}
