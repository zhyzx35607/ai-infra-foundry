pub mod onnx;

use onnx::{Graph, Node};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize)]
pub struct FusionMatch {
    pub strategy: String,
    pub nodes: Vec<String>,
    pub tensors: Vec<String>,
    pub confidence: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct BlockingReason {
    pub source_node: String,
    pub pattern: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub matches: Vec<FusionMatch>,
    pub blocking_reasons: Vec<BlockingReason>,
}

fn label(n: &Node, i: usize) -> String {
    if n.name.is_empty() {
        format!("{}#{}", n.op_type, i)
    } else {
        n.name.clone()
    }
}
fn consumers(g: &Graph) -> HashMap<String, Vec<usize>> {
    let mut m: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, n) in g.nodes.iter().enumerate() {
        for input in &n.inputs {
            if !input.is_empty() {
                m.entry(input.clone()).or_default().push(i);
            }
        }
    }
    m
}
pub fn analyze(g: &Graph) -> Report {
    let users = consumers(g);
    let mut matches = Vec::new();
    let mut blocking_reasons = Vec::new();
    for (i, n) in g.nodes.iter().enumerate() {
        let pattern = "quantized_linear_activation";
        if n.op_type == "QLinearConv" || n.op_type == "QLinearMatMul" {
            let valid = n.domain.is_empty()
                && (n.op_type != "QLinearConv" || n.inputs.len() >= 8)
                && (n.op_type != "QLinearMatMul" || n.inputs.len() >= 8);
            let scale_inputs: Vec<_> = vec![1, 4, 6];
            let missing_scale = scale_inputs.iter().any(|&j| match n.inputs.get(j) {
                Some(s) => !g.initializers.contains_key(s),
                None => true,
            });
            if !valid {
                blocking_reasons.push(BlockingReason {
                    source_node: label(n, i),
                    pattern: pattern.into(),
                    reason: "unsupported domain or incomplete quantized operator inputs".into(),
                });
            } else if missing_scale {
                blocking_reasons.push(BlockingReason {
                    source_node: label(n, i),
                    pattern: pattern.into(),
                    reason: "quantization scales must be constant initializers".into(),
                });
            } else {
                let mut ns = vec![label(n, i)];
                let mut ts = n.outputs.clone();
                let mut activation = false;
                if let Some(out) = n.outputs.first() {
                    if let Some(next) = users.get(out).and_then(|v| v.first()).copied() {
                        let a = &g.nodes[next];
                        if a.op_type == "Relu" && a.inputs.first() == Some(out) {
                            ns.push(label(a, next));
                            ts.extend(a.outputs.clone());
                            activation = true;
                        }
                    }
                }
                matches.push(FusionMatch {
                    strategy: if activation {
                        "quantized_linear_relu"
                    } else {
                        "quantized_linear"
                    }
                    .into(),
                    nodes: ns,
                    tensors: ts,
                    confidence: "high".into(),
                });
            }
        }
        if n.op_type == "Conv" || n.op_type == "MatMul" || n.op_type == "Gemm" {
            let qdq = n.inputs.first().and_then(|x| {
                g.nodes
                    .iter()
                    .enumerate()
                    .find(|(_, q)| q.op_type == "DequantizeLinear" && q.outputs.first() == Some(x))
            });
            if let Some((qi, q)) = qdq {
                let supported = n.domain.is_empty()
                    && (n.op_type != "Conv" || (n.inputs.len() == 2 || n.inputs.len() == 3))
                    && !n.attributes.keys().any(|k| {
                        ![
                            "strides",
                            "pads",
                            "dilations",
                            "group",
                            "kernel_shape",
                            "auto_pad",
                        ]
                        .contains(&k.as_str())
                    });
                if !supported {
                    blocking_reasons.push(BlockingReason {
                        source_node: label(n, i),
                        pattern: "qdq_linear".into(),
                        reason: "unsupported domain, input arity, or operator attribute".into(),
                    });
                } else if let Some(out) = n.outputs.first() {
                    if users.get(out).map_or(0, Vec::len) > 1 {
                        blocking_reasons.push(BlockingReason {
                            source_node: label(n, i),
                            pattern: "conv_activation".into(),
                            reason:
                                "operator output has multiple consumers, preventing safe fusion"
                                    .into(),
                        });
                    } else {
                        let mut ns = vec![label(q, qi), label(n, i)];
                        let mut ts =
                            vec![q.outputs.first().cloned().unwrap_or_default(), out.clone()];
                        let mut strategy = if n.op_type == "Conv" {
                            "conv"
                        } else {
                            "linear"
                        };
                        if let Some(ai) = users.get(out).and_then(|v| v.first()).copied() {
                            let a = &g.nodes[ai];
                            if a.op_type == "Relu" && a.inputs.first() == Some(out) {
                                ns.push(label(a, ai));
                                ts.extend(a.outputs.clone());
                                strategy = if n.op_type == "Conv" {
                                    "conv_relu"
                                } else {
                                    "linear_relu"
                                };
                            }
                        }
                        matches.push(FusionMatch {
                            strategy: strategy.into(),
                            nodes: ns,
                            tensors: ts,
                            confidence: "medium".into(),
                        });
                    }
                }
            }
        }
        if n.op_type == "Add" && n.inputs.len() == 2 {
            let qdq_inputs = n
                .inputs
                .iter()
                .filter(|x| {
                    g.nodes
                        .iter()
                        .any(|q| q.op_type == "DequantizeLinear" && q.outputs.first() == Some(*x))
                })
                .count();
            if qdq_inputs == 2 {
                matches.push(FusionMatch {
                    strategy: "quantized_residual_add_candidate".into(),
                    nodes: vec![label(n, i)],
                    tensors: n.inputs.clone(),
                    confidence: "low".into(),
                });
            } else if qdq_inputs == 1 {
                blocking_reasons.push(BlockingReason {
                    source_node: label(n, i),
                    pattern: "quantized_residual_add".into(),
                    reason: "both residual branches must have compatible quantization boundaries"
                        .into(),
                });
            }
        }
    }
    Report {
        schema_version: 1,
        matches,
        blocking_reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_graph_is_stable() {
        let g = Graph {
            nodes: vec![],
            initializers: HashMap::new(),
            value_info: HashMap::new(),
        };
        assert_eq!(
            serde_json::to_string(&analyze(&g)).unwrap(),
            r#"{"schema_version":1,"matches":[],"blocking_reasons":[]}"#
        );
    }
}
