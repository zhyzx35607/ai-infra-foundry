use std::collections::{HashMap, HashSet};

use crate::graph::{ConstantDef, Graph, GraphError, Op, MAX_CONSTANT_ELEMENTS};

#[derive(Clone, Debug)]
pub struct OptimizationResult {
    pub graph: Graph,
    pub decisions: Vec<String>,
    pub folded_constants: usize,
    pub common_subexpressions: usize,
    pub identity_rewrites: usize,
}

#[derive(Clone, Debug)]
struct TensorValue {
    shape: Vec<usize>,
    data: Vec<f32>,
}

/// Applies bounded compile-time rewrites while preserving the graph's declared f32 order.
pub fn optimize(graph: &Graph) -> Result<OptimizationResult, GraphError> {
    let inferred = graph.infer()?;
    let mut constants = HashMap::<String, TensorValue>::new();
    let original_constant_elements = graph
        .constants
        .iter()
        .map(|constant| constant.data.len())
        .sum::<usize>();
    let mut fold_budget = MAX_CONSTANT_ELEMENTS.saturating_sub(original_constant_elements);
    for constant in &graph.constants {
        constants.insert(
            constant.name.clone(),
            TensorValue {
                shape: constant.shape.clone(),
                data: constant.data.clone(),
            },
        );
    }

    let mut aliases = HashMap::<String, String>::new();
    let output_names: HashSet<&str> = graph.outputs.iter().map(String::as_str).collect();
    let mut nodes = Vec::with_capacity(graph.nodes.len());
    let mut added_constants = Vec::new();
    let mut expressions = HashMap::<String, String>::new();
    let mut decisions = Vec::new();
    let mut folded_constants = 0;
    let mut common_subexpressions = 0;
    let mut identity_rewrites = 0;

    for original in &graph.nodes {
        let mut node = original.clone();
        rewrite_references(&mut node.op, &aliases);

        if !output_names.contains(node.id.as_str()) && is_identity(&node.op, &inferred.shapes) {
            let replacement = only_input(&node.op)
                .expect("unary identity operation has an input")
                .to_owned();
            aliases.insert(node.id.clone(), replacement.clone());
            identity_rewrites += 1;
            decisions.push(format!("removed identity {} -> {replacement}", node.id));
            continue;
        }

        let expression = format!("{:?}", node.op);
        if !output_names.contains(node.id.as_str()) {
            if let Some(existing) = expressions.get(&expression) {
                aliases.insert(node.id.clone(), existing.clone());
                common_subexpressions += 1;
                decisions.push(format!("common subexpression {} -> {existing}", node.id));
                continue;
            }
        }

        let references = references(&node.op);
        let folded_inputs = references
            .iter()
            .map(|name| constants.get(*name))
            .collect::<Option<Vec<_>>>();
        if let Some(folded_inputs) = folded_inputs {
            let output_shape = inferred
                .shapes
                .get(&node.id)
                .expect("inference provides every node shape")
                .clone();
            let output_elements = element_count(&output_shape);
            if output_elements <= fold_budget {
                let value = evaluate(&node.op, &folded_inputs, output_shape.clone());
                fold_budget -= output_elements;
                constants.insert(node.id.clone(), value.clone());
                added_constants.push(ConstantDef {
                    name: node.id.clone(),
                    shape: output_shape,
                    data: value.data,
                });
                expressions.insert(expression, node.id.clone());
                folded_constants += 1;
                decisions.push(format!("constant-folded {}", node.id));
                continue;
            }
        }

        expressions.insert(expression, node.id.clone());
        nodes.push(node);
    }

    let mut optimized = graph.clone();
    optimized.nodes = nodes;
    optimized.constants.extend(added_constants);
    for output in &mut optimized.outputs {
        *output = resolve_alias(output, &aliases).to_owned();
    }
    optimized.infer()?;

    Ok(OptimizationResult {
        graph: optimized,
        decisions,
        folded_constants,
        common_subexpressions,
        identity_rewrites,
    })
}

fn references(op: &Op) -> Vec<&str> {
    match op {
        Op::Add { lhs, rhs } | Op::Mul { lhs, rhs } | Op::MatMul { lhs, rhs } => {
            vec![lhs, rhs]
        }
        Op::Reshape { input, .. } | Op::Transpose { input, .. } | Op::ReduceSum { input, .. } => {
            vec![input]
        }
    }
}

fn only_input(op: &Op) -> Option<&str> {
    match op {
        Op::Reshape { input, .. } | Op::Transpose { input, .. } | Op::ReduceSum { input, .. } => {
            Some(input)
        }
        _ => None,
    }
}

fn rewrite_references(op: &mut Op, aliases: &HashMap<String, String>) {
    let rewrite = |name: &mut String| {
        *name = resolve_alias(name, aliases).to_owned();
    };
    match op {
        Op::Add { lhs, rhs } | Op::Mul { lhs, rhs } | Op::MatMul { lhs, rhs } => {
            rewrite(lhs);
            rewrite(rhs);
        }
        Op::Reshape { input, .. } | Op::Transpose { input, .. } | Op::ReduceSum { input, .. } => {
            rewrite(input)
        }
    }
}

fn resolve_alias<'a>(name: &'a str, aliases: &'a HashMap<String, String>) -> &'a str {
    let mut current = name;
    let mut traversed = HashSet::new();
    while let Some(next) = aliases.get(current) {
        if !traversed.insert(current) {
            break;
        }
        current = next;
    }
    current
}

fn is_identity(op: &Op, shapes: &HashMap<String, Vec<usize>>) -> bool {
    match op {
        Op::Reshape { input, shape } => shapes.get(input).is_some_and(|old| old == shape),
        Op::Transpose { input, axes } => shapes.get(input).is_some_and(|shape| {
            axes.len() == shape.len() && axes.iter().copied().eq(0..shape.len())
        }),
        Op::ReduceSum { axes, .. } => axes.is_empty(),
        _ => false,
    }
}

fn evaluate(op: &Op, inputs: &[&TensorValue], output_shape: Vec<usize>) -> TensorValue {
    let data = match op {
        Op::Add { .. } | Op::Mul { .. } => {
            let (lhs, rhs) = two_inputs(inputs);
            let count = element_count(&output_shape);
            if count == 0 {
                Vec::new()
            } else {
                let left_strides = strides(&lhs.shape);
                let right_strides = strides(&rhs.shape);
                let output_strides = strides(&output_shape);
                let mut values = Vec::with_capacity(count);
                for linear in 0..count {
                    let lhs_index = broadcast_offset(
                        linear,
                        &output_shape,
                        &output_strides,
                        &lhs.shape,
                        &left_strides,
                    );
                    let rhs_index = broadcast_offset(
                        linear,
                        &output_shape,
                        &output_strides,
                        &rhs.shape,
                        &right_strides,
                    );
                    values.push(match op {
                        Op::Add { .. } => lhs.data[lhs_index] + rhs.data[rhs_index],
                        Op::Mul { .. } => lhs.data[lhs_index] * rhs.data[rhs_index],
                        _ => unreachable!(),
                    });
                }
                values
            }
        }
        Op::Reshape { .. } => unary_input(inputs).data.clone(),
        Op::Transpose { axes, .. } => {
            let input = unary_input(inputs);
            if input.data.is_empty() {
                Vec::new()
            } else {
                transpose(input, axes, &output_shape)
            }
        }
        Op::ReduceSum {
            axes, keep_dims, ..
        } => {
            let input = unary_input(inputs);
            reduce_sum(input, axes, *keep_dims, &output_shape)
        }
        Op::MatMul { .. } => {
            let (lhs, rhs) = two_inputs(inputs);
            matmul(lhs, rhs, &output_shape)
        }
    };
    TensorValue {
        shape: output_shape,
        data,
    }
}

fn two_inputs<'a>(inputs: &[&'a TensorValue]) -> (&'a TensorValue, &'a TensorValue) {
    match inputs {
        [lhs, rhs] => (lhs, rhs),
        _ => unreachable!("binary graph operators always have two references"),
    }
}

fn unary_input<'a>(inputs: &[&'a TensorValue]) -> &'a TensorValue {
    match inputs {
        [input] => input,
        _ => unreachable!("unary graph operators always have one reference"),
    }
}

fn element_count(shape: &[usize]) -> usize {
    shape.iter().product()
}

fn strides(shape: &[usize]) -> Vec<usize> {
    let mut result = vec![1; shape.len()];
    for axis in (0..shape.len().saturating_sub(1)).rev() {
        result[axis] = result[axis + 1] * shape[axis + 1];
    }
    result
}

fn broadcast_offset(
    linear: usize,
    output_shape: &[usize],
    output_strides: &[usize],
    input_shape: &[usize],
    input_strides: &[usize],
) -> usize {
    let rank_offset = output_shape.len() - input_shape.len();
    let mut offset = 0;
    for axis in 0..input_shape.len() {
        if input_shape[axis] != 1 {
            let output_axis = rank_offset + axis;
            let coordinate = (linear / output_strides[output_axis]) % output_shape[output_axis];
            offset += coordinate * input_strides[axis];
        }
    }
    offset
}

fn transpose(input: &TensorValue, axes: &[usize], output_shape: &[usize]) -> Vec<f32> {
    if input.data.is_empty() {
        return Vec::new();
    }
    let input_strides = strides(&input.shape);
    let output_strides = strides(output_shape);
    let mut output = vec![0.0f32; element_count(output_shape)];
    for (linear, value) in input.data.iter().copied().enumerate() {
        let mut output_offset = 0;
        for (output_axis, input_axis) in axes.iter().copied().enumerate() {
            let input_coordinate = (linear / input_strides[input_axis]) % input.shape[input_axis];
            output_offset += input_coordinate * output_strides[output_axis];
        }
        output[output_offset] = value;
    }
    output
}

fn reduce_sum(
    input: &TensorValue,
    axes: &[usize],
    keep_dims: bool,
    output_shape: &[usize],
) -> Vec<f32> {
    let output_count = element_count(output_shape);
    let mut output = vec![0.0f32; output_count];
    if input.data.is_empty() {
        return output;
    }
    let input_strides = strides(&input.shape);
    let output_strides = strides(output_shape);
    let reduced = axes.iter().copied().collect::<HashSet<_>>();
    for (linear, value) in input.data.iter().copied().enumerate() {
        let mut output_offset = 0;
        let mut output_axis = 0;
        for input_axis in 0..input.shape.len() {
            if reduced.contains(&input_axis) {
                if keep_dims {
                    output_axis += 1;
                }
                continue;
            }
            let coordinate = (linear / input_strides[input_axis]) % input.shape[input_axis];
            output_offset += coordinate * output_strides[output_axis];
            output_axis += 1;
        }
        output[output_offset] += value;
    }
    output
}

fn matmul(lhs: &TensorValue, rhs: &TensorValue, output_shape: &[usize]) -> Vec<f32> {
    let [rows, columns] = [output_shape[0], output_shape[1]];
    let inner = lhs.shape[1];
    let mut output = vec![0.0f32; element_count(output_shape)];
    for row in 0..rows {
        for column in 0..columns {
            let mut sum = 0.0f32;
            for index in 0..inner {
                let product = lhs.data[row * inner + index] * rhs.data[index * columns + column];
                sum += product;
            }
            output[row * columns + column] = sum;
        }
    }
    output
}
