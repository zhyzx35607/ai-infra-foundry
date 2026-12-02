use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_OPS: usize = 128;
const MAX_TENSORS: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    Fp32,
    Fp16,
    Bf16,
    Int8,
    Int32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Contiguous,
    ChannelsLast,
    Strided,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Dim {
    Static(u64),
    Symbol(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tensor {
    pub id: String,
    pub shape: Vec<Dim>,
    pub dtype: DType,
    pub layout: Layout,
    #[serde(default)]
    pub alias_of: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    Matmul,
    BiasAdd,
    LayerNorm,
    RmsNorm,
    Gelu,
    Relu,
    Softmax,
    Scale,
    Mask,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Operator {
    pub id: String,
    pub kind: OpKind,
    #[serde(default)]
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    #[serde(default)]
    pub side_effect: bool,
    #[serde(default)]
    pub output_contract: Option<TensorContract>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TensorContract {
    pub shape: Vec<Dim>,
    pub dtype: DType,
    pub layout: Layout,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Graph {
    pub operators: Vec<Operator>,
    pub tensors: Vec<Tensor>,
    #[serde(default)]
    pub outputs: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub schema_version: u32,
    pub graph: Graph,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Candidate {
    pub pattern: String,
    pub operators: Vec<String>,
    pub legal: bool,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub schema_version: u32,
    pub candidates: Vec<Candidate>,
}

struct GraphIndex<'a> {
    ops: &'a [Operator],
    tensors: BTreeMap<&'a str, &'a Tensor>,
    consumers: BTreeMap<&'a str, Vec<usize>>,
    outputs: BTreeSet<&'a str>,
}

impl Request {
    pub fn analyze(&self) -> Result<Report, String> {
        if self.schema_version != 1 {
            return Err("schema_version must be 1".into());
        }
        let g = &self.graph;
        if g.operators.is_empty() || g.operators.len() > MAX_OPS {
            return Err(format!("operator count must be 1..={MAX_OPS}"));
        }
        if g.tensors.len() > MAX_TENSORS {
            return Err(format!("tensor count must be at most {MAX_TENSORS}"));
        }
        let mut tensors = BTreeMap::new();
        for t in &g.tensors {
            if t.id.is_empty()
                || t.shape.is_empty()
                || t.shape.iter().any(|d| {
                    matches!(d, Dim::Static(0))
                        || matches!(d, Dim::Symbol(s) if s.trim().is_empty())
                })
                || tensors.insert(t.id.as_str(), t).is_some()
            {
                return Err(
                    "tensor ids must be unique and dimensions must be positive or named symbols"
                        .into(),
                );
            }
        }
        for t in &g.tensors {
            if let Some(alias) = &t.alias_of {
                if !tensors.contains_key(alias.as_str()) || alias == &t.id {
                    return Err(format!(
                        "tensor {} has an unknown or self alias target",
                        t.id
                    ));
                }
                let mut cursor = alias.as_str();
                let mut seen = BTreeSet::from([t.id.as_str()]);
                while let Some(parent) = tensors.get(cursor).and_then(|x| x.alias_of.as_deref()) {
                    if !seen.insert(cursor) {
                        return Err(format!("alias cycle involving tensor {}", t.id));
                    }
                    cursor = parent;
                }
            }
        }
        let mut producers = BTreeMap::new();
        let mut consumers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        let mut op_ids = BTreeSet::new();
        for (i, op) in g.operators.iter().enumerate() {
            if op.id.is_empty() || !op_ids.insert(op.id.as_str()) || op.outputs.is_empty() {
                return Err("operator ids must be unique and outputs non-empty".into());
            }
            for input in &op.inputs {
                if !tensors.contains_key(input.as_str()) {
                    return Err(format!(
                        "operator {} references unknown tensor {input}",
                        op.id
                    ));
                }
                consumers.entry(input).or_default().push(i);
            }
            for output in &op.outputs {
                if !tensors.contains_key(output.as_str())
                    || producers.insert(output.as_str(), i).is_some()
                {
                    return Err(format!("unknown or multiply-produced tensor {output}"));
                }
            }
        }
        for (i, op) in g.operators.iter().enumerate() {
            for input in &op.inputs {
                if producers.get(input.as_str()).is_some_and(|p| *p >= i) {
                    return Err(format!("dependency order violation at operator {}", op.id));
                }
            }
        }
        let outputs: BTreeSet<_> = g.outputs.iter().map(String::as_str).collect();
        if outputs.iter().any(|id| !tensors.contains_key(id)) {
            return Err("graph output references unknown tensor".into());
        }
        let ix = GraphIndex {
            ops: &g.operators,
            tensors,
            consumers,
            outputs,
        };
        let mut candidates = Vec::new();
        for i in 0..g.operators.len() {
            for j in i + 1..g.operators.len() {
                let edge = g.operators[i]
                    .outputs
                    .iter()
                    .any(|tensor| g.operators[j].inputs.contains(tensor))
                    || g.operators[j]
                        .outputs
                        .iter()
                        .any(|tensor| g.operators[i].inputs.contains(tensor));
                if !edge {
                    continue;
                }
                add_candidate(
                    &ix,
                    i,
                    j,
                    pattern(&g.operators[i].kind, &g.operators[j].kind),
                    &mut candidates,
                );
            }
        }
        candidates.sort_by(|a, b| {
            a.operators
                .cmp(&b.operators)
                .then(a.pattern.cmp(&b.pattern))
        });
        candidates.dedup_by(|a, b| a.operators == b.operators && a.pattern == b.pattern);
        Ok(Report {
            schema_version: 1,
            candidates,
        })
    }
}

fn pattern(a: &OpKind, b: &OpKind) -> &'static str {
    match (a, b) {
        (OpKind::Matmul, OpKind::BiasAdd) | (OpKind::BiasAdd, OpKind::Matmul) => "linear_bias",
        (OpKind::BiasAdd, OpKind::Gelu | OpKind::Relu)
        | (OpKind::Gelu | OpKind::Relu, OpKind::BiasAdd)
        | (OpKind::Matmul, OpKind::Gelu | OpKind::Relu)
        | (OpKind::Gelu | OpKind::Relu, OpKind::Matmul) => "linear_activation",
        (OpKind::Matmul, OpKind::LayerNorm | OpKind::RmsNorm)
        | (OpKind::LayerNorm | OpKind::RmsNorm, OpKind::Matmul) => "linear_normalization",
        (OpKind::Mask, OpKind::Softmax)
        | (OpKind::Softmax, OpKind::Mask)
        | (OpKind::Scale, OpKind::Mask)
        | (OpKind::Mask, OpKind::Scale)
        | (OpKind::Scale, OpKind::Softmax)
        | (OpKind::Softmax, OpKind::Scale) => "attention_adjacent",
        (OpKind::LayerNorm, OpKind::Gelu | OpKind::Relu)
        | (OpKind::Gelu | OpKind::Relu, OpKind::LayerNorm)
        | (OpKind::RmsNorm, OpKind::Gelu | OpKind::Relu)
        | (OpKind::Gelu | OpKind::Relu, OpKind::RmsNorm) => "normalization_activation",
        _ => "unsupported_pair",
    }
}

fn add_candidate(ix: &GraphIndex<'_>, a: usize, b: usize, pattern: &str, out: &mut Vec<Candidate>) {
    let (first, second) = (&ix.ops[a], &ix.ops[b]);
    let mut reasons = Vec::new();
    let edge = first
        .outputs
        .iter()
        .find(|t| second.inputs.contains(t))
        .or_else(|| second.outputs.iter().find(|t| first.inputs.contains(t)));
    let Some(edge) = edge else {
        return;
    };
    for op in [first, second] {
        if op.side_effect {
            reasons.push(format!(
                "dependency_conflict: operator {} has side effects",
                op.id
            ));
        }
    }
    let source = ix.tensors[edge.as_str()];
    // Check consistency among a producer's result and the consuming operator's other
    // elementwise operands; the shared edge itself is one tensor and cannot conflict with itself.
    let consumer = if first.outputs.contains(edge) {
        second
    } else {
        first
    };
    if let Some(contract) = &consumer.output_contract {
        if contract.shape != source.shape {
            reasons
                .push("shape_conflict: declared output contract differs from fused input".into());
        }
        if contract.dtype != source.dtype {
            reasons
                .push("dtype_conflict: declared output contract differs from fused input".into());
        }
        if contract.layout != source.layout {
            reasons
                .push("layout_conflict: declared output contract differs from fused input".into());
        }
    }
    if matches!(
        consumer.kind,
        OpKind::BiasAdd
            | OpKind::Scale
            | OpKind::Mask
            | OpKind::Gelu
            | OpKind::Relu
            | OpKind::Softmax
            | OpKind::LayerNorm
            | OpKind::RmsNorm
    ) {
        for other in consumer.inputs.iter().filter(|id| *id != edge) {
            let t = ix.tensors[other.as_str()];
            if t.shape != source.shape && t.shape.len() == source.shape.len() {
                reasons.push(format!(
                    "shape_conflict: operand {other} is not shape-compatible with {edge}"
                ));
            }
            if t.dtype != source.dtype {
                reasons.push(format!(
                    "dtype_conflict: operand {other} differs from {edge}"
                ));
            }
            if t.layout != source.layout {
                reasons.push(format!(
                    "layout_conflict: operand {other} differs from {edge}"
                ));
            }
        }
    }
    for t in ix.tensors.values() {
        if t.alias_of.as_deref() == Some(edge.as_str()) {
            reasons.push(format!(
                "aliasing_conflict: tensor {} aliases intermediate {edge}",
                t.id
            ));
        }
    }
    if ix.outputs.contains(edge.as_str()) {
        reasons.push(format!(
            "dependency_conflict: intermediate {edge} is a graph output"
        ));
    }
    if ix
        .consumers
        .get(edge.as_str())
        .is_some_and(|cs| cs.iter().any(|consumer| *consumer != a && *consumer != b))
    {
        reasons.push(format!(
            "dependency_conflict: intermediate {edge} has consumers outside candidate"
        ));
    }
    reasons.sort();
    reasons.dedup();
    out.push(Candidate {
        pattern: pattern.into(),
        operators: vec![first.id.clone(), second.id.clone()],
        legal: reasons.is_empty(),
        reasons,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_and_reports_shape_boundary_and_alias_rejections_deterministically() {
        let request: Request =
            serde_json::from_str(include_str!("../fixtures/adversarial.json")).unwrap();
        let first = serde_json::to_string(&request.analyze().unwrap()).unwrap();
        assert_eq!(
            first,
            serde_json::to_string(&request.analyze().unwrap()).unwrap()
        );
        let report = request.analyze().unwrap();
        let candidate = report
            .candidates
            .iter()
            .find(|c| c.operators == ["projection", "gelu"])
            .unwrap();
        assert!(!candidate.legal);
        assert!(candidate
            .reasons
            .iter()
            .any(|r| r.starts_with("aliasing_conflict:")));
        assert!(candidate
            .reasons
            .iter()
            .any(|r| r.starts_with("dependency_conflict:")));
        assert!(candidate
            .reasons
            .iter()
            .any(|r| r.starts_with("shape_conflict:")));
    }
    #[test]
    fn rejects_non_topological_dependencies() {
        let mut request: Request =
            serde_json::from_str(include_str!("../fixtures/valid.json")).unwrap();
        request.graph.operators.swap(0, 1);
        assert!(request.analyze().unwrap_err().contains("dependency order"));
    }
}
