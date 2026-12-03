//! Bounded validation for data-only ONNX graph metadata.
//!
//! This module deliberately does not load ONNX protobufs or execute operators.
//! It accepts the compact tensor/node description used by the analyzer and
//! verifies that the declared metadata stays within fixed resource bounds.

use crate::engine::Graph;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_GRAPH_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_TENSORS: usize = 100_000;
pub const MAX_NODES: usize = 100_000;
pub const MAX_RANK: usize = 16;
pub const MAX_DIMENSION: usize = 1_000_000_000;
pub const MAX_TOTAL_ELEMENTS: usize = 1_000_000_000;

/// Parse a graph JSON document while enforcing its byte limit before serde
/// allocates graph structures.
pub fn parse_graph(bytes: &[u8]) -> Result<Graph, String> {
    if bytes.len() > MAX_GRAPH_BYTES {
        return Err(format!("graph JSON exceeds {MAX_GRAPH_BYTES} byte limit"));
    }
    let graph: Graph =
        serde_json::from_slice(bytes).map_err(|error| format!("invalid graph JSON: {error}"))?;
    validate_graph(&graph)?;
    Ok(graph)
}

/// Validate graph structure and return sorted, unique unsupported operator
/// types. Unsupported operators remain analyzable and are surfaced as report
/// diagnostics by callers.
pub fn validate_graph(graph: &Graph) -> Result<Vec<String>, String> {
    if graph.tensors.is_empty() {
        return Err("graph must contain at least one tensor".into());
    }
    if graph.tensors.len() > MAX_TENSORS {
        return Err(format!("graph exceeds tensor limit ({MAX_TENSORS})"));
    }
    if graph.nodes.len() > MAX_NODES {
        return Err(format!("graph exceeds node limit ({MAX_NODES})"));
    }

    let mut tensor_names = BTreeSet::new();
    let mut total_elements = 0_usize;
    for tensor in &graph.tensors {
        if tensor.name.is_empty() || !tensor_names.insert(tensor.name.as_str()) {
            return Err(format!("empty or duplicate tensor name: {}", tensor.name));
        }
        if tensor.shape.len() > MAX_RANK {
            return Err(format!(
                "tensor {} rank exceeds limit ({MAX_RANK})",
                tensor.name
            ));
        }
        let mut elements = 1_usize;
        for &dimension in &tensor.shape {
            if dimension == 0 || dimension > MAX_DIMENSION {
                return Err(format!(
                    "tensor {} has zero or oversized dimension",
                    tensor.name
                ));
            }
            elements = elements
                .checked_mul(dimension)
                .ok_or_else(|| format!("tensor {} element count overflows", tensor.name))?;
            if elements > MAX_TOTAL_ELEMENTS {
                return Err(format!(
                    "tensor {} exceeds element limit ({MAX_TOTAL_ELEMENTS})",
                    tensor.name
                ));
            }
        }
        total_elements = total_elements
            .checked_add(elements)
            .ok_or_else(|| "graph tensor element count overflows".to_owned())?;
        if total_elements > MAX_TOTAL_ELEMENTS {
            return Err(format!(
                "graph exceeds total tensor element limit ({MAX_TOTAL_ELEMENTS})"
            ));
        }
        let dtype = tensor.dtype.to_ascii_lowercase();
        if !matches!(
            dtype.as_str(),
            "float16"
                | "float32"
                | "float64"
                | "bfloat16"
                | "int8"
                | "uint8"
                | "int16"
                | "uint16"
                | "int32"
                | "uint32"
                | "int64"
                | "uint64"
                | "float"
                | "double"
        ) {
            return Err(format!(
                "tensor {} has unsupported numeric dtype {}",
                tensor.name, tensor.dtype
            ));
        }
    }

    let mut node_names = BTreeSet::new();
    let mut producers = BTreeMap::<&str, usize>::new();
    let mut unsupported = BTreeSet::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        if node.name.is_empty() || !node_names.insert(node.name.as_str()) {
            return Err(format!("empty or duplicate node name: {}", node.name));
        }
        if node.op.is_empty() {
            return Err(format!("node {} has an empty operator type", node.name));
        }
        if node.outputs.is_empty() {
            return Err(format!("node {} has no outputs", node.name));
        }
        for tensor_name in node.inputs.iter().chain(&node.outputs) {
            if !tensor_names.contains(tensor_name.as_str()) {
                return Err(format!(
                    "node {} references unknown tensor {}",
                    node.name, tensor_name
                ));
            }
        }
        let mut output_names = BTreeSet::new();
        for output in &node.outputs {
            if !output_names.insert(output.as_str()) {
                return Err(format!(
                    "node {} lists output tensor {} more than once",
                    node.name, output
                ));
            }
            if producers.insert(output, index).is_some() {
                return Err(format!("tensor {output} has multiple producers"));
            }
        }
        if !is_supported_operator(&node.op) {
            unsupported.insert(node.op.clone());
        }
    }

    for (index, node) in graph.nodes.iter().enumerate() {
        for input in &node.inputs {
            if producers
                .get(input.as_str())
                .is_some_and(|&producer| producer >= index)
            {
                return Err(format!(
                    "node {} is not in topological order for tensor {input}",
                    node.name
                ));
            }
        }
    }

    Ok(unsupported.into_iter().collect())
}

/// Operators for which the analyzer has a defined connectivity/error policy.
pub fn is_supported_operator(op: &str) -> bool {
    matches!(
        op,
        "Identity"
            | "Relu"
            | "Clip"
            | "Add"
            | "Sub"
            | "Mul"
            | "Div"
            | "MatMul"
            | "Gemm"
            | "Conv"
            | "AveragePool"
            | "GlobalAveragePool"
            | "MaxPool"
            | "Softmax"
            | "Sigmoid"
            | "Tanh"
            | "Reshape"
            | "Transpose"
            | "Flatten"
            | "Concat"
    )
}
