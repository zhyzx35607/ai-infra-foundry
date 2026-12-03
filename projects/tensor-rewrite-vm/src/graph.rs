use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

pub const MAX_RANK: usize = 16;
pub const MAX_DIMENSION: usize = 1 << 20;
pub const MAX_ELEMENTS: usize = 1 << 20;
pub const MAX_NODES: usize = 4_096;
pub const MAX_DEFINITIONS: usize = 4_096;
pub const MAX_OUTPUTS: usize = 4_096;
pub const MAX_INPUT_ELEMENTS: usize = 4 << 20;
pub const MAX_CONSTANT_ELEMENTS: usize = 4 << 20;
pub const MAX_GRAPH_WORK: usize = 1 << 27;
const MAX_NAME_LENGTH: usize = 128;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Graph {
    #[serde(default)]
    pub inputs: Vec<InputDef>,
    #[serde(default)]
    pub constants: Vec<ConstantDef>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub outputs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputDef {
    pub name: String,
    pub shape: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstantDef {
    pub name: String,
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    #[serde(flatten)]
    pub op: Op,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Add {
        lhs: String,
        rhs: String,
    },
    Mul {
        lhs: String,
        rhs: String,
    },
    Reshape {
        input: String,
        shape: Vec<usize>,
    },
    Transpose {
        input: String,
        axes: Vec<usize>,
    },
    ReduceSum {
        input: String,
        axes: Vec<usize>,
        #[serde(default)]
        keep_dims: bool,
    },
    MatMul {
        lhs: String,
        rhs: String,
    },
}

impl Op {
    pub fn inputs(&self) -> Vec<&str> {
        match self {
            Self::Add { lhs, rhs } | Self::Mul { lhs, rhs } | Self::MatMul { lhs, rhs } => {
                vec![lhs, rhs]
            }
            Self::Reshape { input, .. }
            | Self::Transpose { input, .. }
            | Self::ReduceSum { input, .. } => vec![input],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InferredGraph {
    pub graph: Graph,
    pub shapes: HashMap<String, Vec<usize>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphError {
    message: String,
}

impl GraphError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for GraphError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for GraphError {}

impl Graph {
    pub fn infer(&self) -> Result<InferredGraph, GraphError> {
        if self.nodes.len() > MAX_NODES {
            return Err(GraphError::new(format!(
                "graph has {} nodes, limit is {MAX_NODES}",
                self.nodes.len()
            )));
        }

        let definition_count = self
            .inputs
            .len()
            .checked_add(self.constants.len())
            .and_then(|count| count.checked_add(self.nodes.len()))
            .ok_or_else(|| GraphError::new("definition count overflow"))?;
        if definition_count > MAX_DEFINITIONS {
            return Err(GraphError::new(format!(
                "graph has {definition_count} definitions, limit is {MAX_DEFINITIONS}"
            )));
        }

        let mut shapes = HashMap::with_capacity(definition_count);
        let mut names = HashSet::with_capacity(definition_count);
        let mut graph_work = 0usize;
        let mut input_elements = 0usize;

        for input in &self.inputs {
            validate_name(&input.name)?;
            insert_name(&mut names, &input.name)?;
            let elements = validate_shape(&input.shape)?;
            input_elements = input_elements
                .checked_add(elements)
                .ok_or_else(|| GraphError::new("input element count overflow"))?;
            if input_elements > MAX_INPUT_ELEMENTS {
                return Err(GraphError::new(format!(
                    "inputs contain more than {MAX_INPUT_ELEMENTS} elements"
                )));
            }
            shapes.insert(input.name.clone(), input.shape.clone());
        }

        let mut constant_elements = 0usize;
        for constant in &self.constants {
            validate_name(&constant.name)?;
            insert_name(&mut names, &constant.name)?;
            let elements = validate_shape(&constant.shape)?;
            if elements != constant.data.len() {
                return Err(GraphError::new(format!(
                    "constant '{}' has {} values, expected {elements} for shape {:?}",
                    constant.name,
                    constant.data.len(),
                    constant.shape
                )));
            }
            constant_elements = constant_elements
                .checked_add(elements)
                .ok_or_else(|| GraphError::new("constant element count overflow"))?;
            if constant_elements > MAX_CONSTANT_ELEMENTS {
                return Err(GraphError::new(format!(
                    "constants contain more than {MAX_CONSTANT_ELEMENTS} elements"
                )));
            }
            shapes.insert(constant.name.clone(), constant.shape.clone());
        }

        for node in &self.nodes {
            validate_name(&node.id)?;
            insert_name(&mut names, &node.id)?;
            for input in node.op.inputs() {
                if !shapes.contains_key(input) {
                    return Err(GraphError::new(format!(
                        "node '{}' references undefined or forward value '{input}'",
                        node.id
                    )));
                }
            }
            let output_shape = infer_node_shape(&node.op, &shapes)
                .map_err(|error| GraphError::new(format!("node '{}': {error}", node.id)))?;
            validate_shape(&output_shape)
                .map_err(|error| GraphError::new(format!("node '{}': {error}", node.id)))?;
            graph_work = graph_work
                .checked_add(operation_work(&node.op, &shapes, &output_shape)?)
                .ok_or_else(|| GraphError::new("graph work count overflow"))?;
            if graph_work > MAX_GRAPH_WORK {
                return Err(GraphError::new(format!(
                    "graph exceeds the {MAX_GRAPH_WORK} scalar-operation work limit"
                )));
            }
            shapes.insert(node.id.clone(), output_shape);
        }

        if self.outputs.is_empty() {
            return Err(GraphError::new("graph must declare at least one output"));
        }
        if self.outputs.len() > MAX_OUTPUTS {
            return Err(GraphError::new(format!(
                "graph has {} outputs, limit is {MAX_OUTPUTS}",
                self.outputs.len()
            )));
        }
        let mut output_names = HashSet::with_capacity(self.outputs.len());
        for output in &self.outputs {
            if !shapes.contains_key(output) {
                return Err(GraphError::new(format!(
                    "output references undefined value '{output}'"
                )));
            }
            if !output_names.insert(output) {
                return Err(GraphError::new(format!("duplicate output name '{output}'")));
            }
        }

        Ok(InferredGraph {
            graph: self.clone(),
            shapes,
        })
    }
}

fn operation_work(
    op: &Op,
    shapes: &HashMap<String, Vec<usize>>,
    output_shape: &[usize],
) -> Result<usize, GraphError> {
    match op {
        Op::Add { .. } | Op::Mul { .. } | Op::Reshape { .. } | Op::Transpose { .. } => {
            element_count(output_shape)
        }
        Op::ReduceSum { input, .. } => element_count(shape_for(shapes, input)?),
        Op::MatMul { lhs, rhs } => {
            let lhs_shape = shape_for(shapes, lhs)?;
            let rhs_shape = shape_for(shapes, rhs)?;
            lhs_shape[0]
                .checked_mul(lhs_shape[1])
                .and_then(|work| work.checked_mul(rhs_shape[1]))
                .ok_or_else(|| GraphError::new("matmul work count overflow"))
        }
    }
}

pub fn element_count(shape: &[usize]) -> Result<usize, GraphError> {
    if shape.len() > MAX_RANK {
        return Err(GraphError::new(format!(
            "rank {} exceeds limit {MAX_RANK}",
            shape.len()
        )));
    }
    if let Some(&dimension) = shape.iter().find(|&&dimension| dimension > MAX_DIMENSION) {
        return Err(GraphError::new(format!(
            "dimension {dimension} exceeds limit {MAX_DIMENSION}"
        )));
    }
    if shape.contains(&0) {
        return Ok(0);
    }
    shape.iter().try_fold(1usize, |count, &dimension| {
        count
            .checked_mul(dimension)
            .ok_or_else(|| GraphError::new("shape element count overflows usize"))
    })
}

fn validate_shape(shape: &[usize]) -> Result<usize, GraphError> {
    let elements = element_count(shape)?;
    if elements > MAX_ELEMENTS {
        return Err(GraphError::new(format!(
            "shape {:?} has {elements} elements, limit is {MAX_ELEMENTS}",
            shape
        )));
    }
    Ok(elements)
}

fn validate_name(name: &str) -> Result<(), GraphError> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(GraphError::new("value names must not be empty"));
    };
    if name.len() > MAX_NAME_LENGTH
        || !(first == '_' || first.is_ascii_alphabetic())
        || !chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
    {
        return Err(GraphError::new(format!(
            "invalid value name '{name}', expected an ASCII identifier of at most {MAX_NAME_LENGTH} bytes"
        )));
    }
    Ok(())
}

fn insert_name(names: &mut HashSet<String>, name: &str) -> Result<(), GraphError> {
    if !names.insert(name.to_owned()) {
        return Err(GraphError::new(format!("duplicate value name '{name}'")));
    }
    Ok(())
}

fn infer_node_shape(
    op: &Op,
    shapes: &HashMap<String, Vec<usize>>,
) -> Result<Vec<usize>, GraphError> {
    match op {
        Op::Add { lhs, rhs } | Op::Mul { lhs, rhs } => {
            let lhs_shape = shape_for(shapes, lhs)?;
            let rhs_shape = shape_for(shapes, rhs)?;
            broadcast_shape(lhs_shape, rhs_shape)
        }
        Op::Reshape { input, shape } => {
            let input_shape = shape_for(shapes, input)?;
            let input_elements = element_count(input_shape)?;
            let output_elements = validate_shape(shape)?;
            if input_elements != output_elements {
                return Err(GraphError::new(format!(
                    "cannot reshape {:?} ({input_elements} elements) to {:?} ({output_elements} elements)",
                    input_shape, shape
                )));
            }
            Ok(shape.clone())
        }
        Op::Transpose { input, axes } => {
            let input_shape = shape_for(shapes, input)?;
            if axes.len() != input_shape.len() {
                return Err(GraphError::new(format!(
                    "transpose has {} axes for rank {} input",
                    axes.len(),
                    input_shape.len()
                )));
            }
            let mut seen = vec![false; input_shape.len()];
            let mut output_shape = Vec::with_capacity(axes.len());
            for &axis in axes {
                if axis >= input_shape.len() || seen[axis] {
                    return Err(GraphError::new(format!(
                        "transpose axes {axes:?} are not a permutation of 0..{}",
                        input_shape.len()
                    )));
                }
                seen[axis] = true;
                output_shape.push(input_shape[axis]);
            }
            Ok(output_shape)
        }
        Op::ReduceSum {
            input,
            axes,
            keep_dims,
        } => {
            let input_shape = shape_for(shapes, input)?;
            let mut reduced = vec![false; input_shape.len()];
            for &axis in axes {
                if axis >= input_shape.len() || reduced[axis] {
                    return Err(GraphError::new(format!(
                        "reduction axes {axes:?} contain an invalid or duplicate axis for rank {}",
                        input_shape.len()
                    )));
                }
                reduced[axis] = true;
            }
            Ok(input_shape
                .iter()
                .enumerate()
                .filter_map(|(axis, &dimension)| {
                    if reduced[axis] {
                        keep_dims.then_some(1)
                    } else {
                        Some(dimension)
                    }
                })
                .collect())
        }
        Op::MatMul { lhs, rhs } => {
            let lhs_shape = shape_for(shapes, lhs)?;
            let rhs_shape = shape_for(shapes, rhs)?;
            if lhs_shape.len() != 2 || rhs_shape.len() != 2 {
                return Err(GraphError::new(format!(
                    "matmul requires rank-2 operands, got ranks {} and {}",
                    lhs_shape.len(),
                    rhs_shape.len()
                )));
            }
            if lhs_shape[1] != rhs_shape[0] {
                return Err(GraphError::new(format!(
                    "matmul inner dimensions differ, {} and {}",
                    lhs_shape[1], rhs_shape[0]
                )));
            }
            Ok(vec![lhs_shape[0], rhs_shape[1]])
        }
    }
}

fn shape_for<'a>(
    shapes: &'a HashMap<String, Vec<usize>>,
    name: &str,
) -> Result<&'a [usize], GraphError> {
    shapes
        .get(name)
        .map(Vec::as_slice)
        .ok_or_else(|| GraphError::new(format!("undefined value '{name}'")))
}

pub fn broadcast_shape(lhs: &[usize], rhs: &[usize]) -> Result<Vec<usize>, GraphError> {
    if lhs.len() > MAX_RANK || rhs.len() > MAX_RANK {
        return Err(GraphError::new(format!(
            "broadcast operand rank exceeds limit {MAX_RANK}"
        )));
    }
    let rank = lhs.len().max(rhs.len());
    let mut output = Vec::with_capacity(rank);
    for offset in 0..rank {
        let lhs_dim = lhs
            .len()
            .checked_sub(offset + 1)
            .map(|index| lhs[index])
            .unwrap_or(1);
        let rhs_dim = rhs
            .len()
            .checked_sub(offset + 1)
            .map(|index| rhs[index])
            .unwrap_or(1);
        let dimension = if lhs_dim == rhs_dim {
            lhs_dim
        } else if lhs_dim == 1 {
            rhs_dim
        } else if rhs_dim == 1 {
            lhs_dim
        } else {
            return Err(GraphError::new(format!(
                "shapes {lhs:?} and {rhs:?} are not broadcast-compatible"
            )));
        };
        output.push(dimension);
    }
    output.reverse();
    validate_shape(&output)?;
    Ok(output)
}
