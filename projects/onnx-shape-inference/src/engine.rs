use crate::diagnostic::{Diagnostic, DiagnosticCode};
use crate::ir::{DType, Dim, DimExpr, Graph, OperatorInput, TensorType};
use crate::operators::InferenceResult;
use crate::solver::{Constraint, ConstraintKind, ConstraintSolver, Provenance};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceStatus {
    Proven,
    Conditional,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InferenceReport {
    pub graph: Graph,
    pub node_order: Vec<String>,
    pub value_status: BTreeMap<String, InferenceStatus>,
    pub constraints: Vec<Constraint>,
    pub unresolved_constraints: Vec<Constraint>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn infer_graph(graph: &Graph) -> InferenceReport {
    let (order, mut diagnostics) = validate_graph(graph);
    let mut inferred = graph.clone();
    let mut values = BTreeMap::<String, TensorType>::new();
    let constants = graph.initializers.clone();
    let mut conditional_constraint_values = BTreeMap::<String, BTreeSet<String>>::new();
    let mut all_constraints = Vec::new();

    if !diagnostics.is_empty() {
        for input in &graph.inputs {
            values.insert(input.name.clone(), input.tensor.clone());
        }
        for (name, constant) in &graph.initializers {
            values.insert(name.clone(), constant.tensor_type());
        }
        inferred.value_info = values.clone();
        let value_status = values
            .iter()
            .map(|(name, ty)| (name.clone(), status_for(ty, false)))
            .collect();
        return InferenceReport {
            graph: inferred,
            node_order: Vec::new(),
            value_status,
            constraints: Vec::new(),
            unresolved_constraints: Vec::new(),
            diagnostics,
        };
    }

    for input in &graph.inputs {
        values.insert(input.name.clone(), input.tensor.clone());
    }
    for (name, constant) in &graph.initializers {
        values.insert(name.clone(), constant.tensor_type());
    }

    for index in &order {
        let node = &graph.nodes[*index];
        let location = node_location(node, *index);
        let op_inputs: Vec<OperatorInput> = node
            .inputs
            .iter()
            .map(|name| OperatorInput {
                tensor: values
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| TensorType::unknown(crate::ir::DType::F32)),
                constant: constants.get(name).cloned(),
            })
            .collect();
        let result = crate::operators::infer_operator(node, &op_inputs);
        match result {
            Ok(InferenceResult {
                outputs,
                mut constraints,
            }) => {
                if outputs.len() != node.outputs.len() {
                    diagnostics.push(Diagnostic::new(
                        DiagnosticCode::ShapeMismatch,
                        Some(location.clone()),
                        format!(
                            "operator `{}` returned {} output types for {} output values",
                            node.op,
                            outputs.len(),
                            node.outputs.len()
                        ),
                    ));
                    for output in &node.outputs {
                        values.insert(output.clone(), unknown_output_type(&op_inputs));
                    }
                    continue;
                }
                for constraint in &mut constraints {
                    if constraint
                        .provenance
                        .node
                        .as_deref()
                        .map_or(true, str::is_empty)
                    {
                        constraint.provenance.node = Some(location.clone());
                    }
                }
                for constraint in &constraints {
                    let key = serde_json::to_string(constraint).unwrap_or_default();
                    conditional_constraint_values
                        .entry(key)
                        .or_default()
                        .extend(node.outputs.iter().cloned());
                }
                all_constraints.extend(constraints);
                for (name, tensor) in node.outputs.iter().zip(outputs) {
                    values.insert(name.clone(), tensor);
                }
            }
            Err(mut diagnostic) => {
                if diagnostic.node.as_deref().map_or(true, str::is_empty) {
                    diagnostic.node = Some(location);
                }
                diagnostics.push(diagnostic);
                for output in &node.outputs {
                    values.insert(output.clone(), unknown_output_type(&op_inputs));
                }
            }
        }
    }

    for (name, declared) in &graph.value_info {
        let Some(actual) = values.get(name) else {
            continue;
        };
        let node_location = graph
            .nodes
            .iter()
            .enumerate()
            .find(|(_, node)| node.outputs.iter().any(|output| output == name))
            .map(|(index, node)| node_location(node, index));
        if actual.dtype != declared.dtype {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::TypeMismatch,
                node_location.clone(),
                format!(
                    "value_info for `{name}` declares {:?}, but inference produced {:?}",
                    declared.dtype, actual.dtype
                ),
            ));
        }
        match (&actual.shape, &declared.shape) {
            (Some(actual_shape), Some(declared_shape))
                if actual_shape.len() != declared_shape.len() =>
            {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::RankMismatch,
                    node_location.clone(),
                    format!(
                        "value_info for `{name}` declares rank {}, but inference produced rank {}",
                        declared_shape.len(),
                        actual_shape.len()
                    ),
                ));
            }
            (Some(actual_shape), Some(declared_shape)) => {
                for (axis, (actual_dim, declared_dim)) in
                    actual_shape.iter().zip(declared_shape).enumerate()
                {
                    if !same_proven_dim(actual_dim, declared_dim) {
                        let constraint = Constraint::new(
                            ConstraintKind::Equal {
                                left: actual_dim.clone(),
                                right: declared_dim.clone(),
                            },
                            Provenance::new(
                                node_location.clone(),
                                None,
                                format!(
                                    "value_info `{name}` axis {axis} agrees with inferred shape"
                                ),
                            ),
                        );
                        let key = serde_json::to_string(&constraint).unwrap_or_default();
                        conditional_constraint_values
                            .entry(key)
                            .or_default()
                            .insert(name.clone());
                        all_constraints.push(constraint);
                    }
                }
            }
            (None, Some(declared_shape)) => {
                let constraint = Constraint::new(
                    ConstraintKind::Rank {
                        value: name.clone(),
                        min: declared_shape.len() as u32,
                        max: Some(declared_shape.len() as u32),
                    },
                    Provenance::new(
                        node_location.clone(),
                        None,
                        format!("value_info `{name}` declares rank {}", declared_shape.len()),
                    ),
                );
                let key = serde_json::to_string(&constraint).unwrap_or_default();
                conditional_constraint_values
                    .entry(key)
                    .or_default()
                    .insert(name.clone());
                all_constraints.push(constraint);
            }
            _ => {}
        }
    }

    let mut solver = ConstraintSolver::default();
    solver.add_all(all_constraints.clone());
    for (name, tensor) in &values {
        if let Some(rank) = tensor.rank() {
            solver.set_rank(
                name,
                rank as u32,
                Provenance::new(None, None, "inferred tensor rank"),
            );
        }
    }
    let solved = solver.solve();
    diagnostics.extend(solved.diagnostics.clone());
    let unresolved_keys: BTreeSet<String> = solved
        .unresolved
        .iter()
        .map(|constraint| serde_json::to_string(constraint).unwrap_or_default())
        .collect();
    let conditional_values: BTreeSet<String> = conditional_constraint_values
        .into_iter()
        .filter(|(key, _)| unresolved_keys.contains(key))
        .flat_map(|(_, names)| names)
        .collect();
    for tensor in values.values_mut() {
        if let Some(shape) = &mut tensor.shape {
            for dim in shape {
                *dim = substitute_dim(dim, &solved.substitutions, 0);
            }
        }
    }
    all_constraints.sort_by_key(|constraint| serde_json::to_string(constraint).unwrap_or_default());
    all_constraints.dedup();
    let unresolved_constraints = solved.unresolved;
    let value_status = values
        .iter()
        .map(|(name, ty)| {
            (
                name.clone(),
                status_for(ty, conditional_values.contains(name)),
            )
        })
        .collect();

    inferred.nodes = order
        .iter()
        .map(|index| graph.nodes[*index].clone())
        .collect();
    inferred.value_info = values;
    InferenceReport {
        graph: inferred,
        node_order: order
            .iter()
            .map(|index| node_location(&graph.nodes[*index], *index))
            .collect(),
        value_status,
        constraints: all_constraints,
        unresolved_constraints,
        diagnostics,
    }
}

fn status_for(tensor: &TensorType, conditional: bool) -> InferenceStatus {
    match &tensor.shape {
        None => InferenceStatus::Unknown,
        Some(shape) if shape.iter().any(Dim::is_unknown) => InferenceStatus::Unknown,
        Some(shape) if conditional || shape.iter().any(Dim::is_conditional) => {
            InferenceStatus::Conditional
        }
        Some(_) => InferenceStatus::Proven,
    }
}

fn same_proven_dim(left: &Dim, right: &Dim) -> bool {
    match (left, right) {
        (Dim::Known(a), Dim::Known(b)) => a == b,
        (Dim::Symbol(a), Dim::Symbol(b)) => a == b,
        (Dim::Expr(a), Dim::Expr(b)) => a == b,
        _ => false,
    }
}

fn unknown_output_type(inputs: &[OperatorInput]) -> TensorType {
    TensorType::unknown(
        inputs
            .first()
            .map(|i| i.tensor.dtype.clone())
            .unwrap_or_default(),
    )
}

fn substitute_dim(dim: &Dim, substitutions: &BTreeMap<String, Dim>, depth: usize) -> Dim {
    if depth > 64 {
        return Dim::Unknown;
    }
    match dim {
        Dim::Symbol(name) => match substitutions.get(name) {
            Some(next) if next != dim => substitute_dim(next, substitutions, depth + 1),
            _ => dim.clone(),
        },
        Dim::Expr(DimExpr::Broadcast { left, right }) => Dim::Expr(DimExpr::Broadcast {
            left: Box::new(substitute_dim(left, substitutions, depth + 1)),
            right: Box::new(substitute_dim(right, substitutions, depth + 1)),
        }),
        Dim::Expr(DimExpr::ConvOutput {
            input,
            kernel,
            stride,
            pad_begin,
            pad_end,
            dilation,
        }) => Dim::Expr(DimExpr::ConvOutput {
            input: Box::new(substitute_dim(input, substitutions, depth + 1)),
            kernel: Box::new(substitute_dim(kernel, substitutions, depth + 1)),
            stride: *stride,
            pad_begin: *pad_begin,
            pad_end: *pad_end,
            dilation: *dilation,
        }),
        Dim::Expr(DimExpr::CeilDiv { value, divisor }) => Dim::Expr(DimExpr::CeilDiv {
            value: Box::new(substitute_dim(value, substitutions, depth + 1)),
            divisor: *divisor,
        }),
        Dim::Expr(DimExpr::Product { factors }) => Dim::Expr(DimExpr::Product {
            factors: factors
                .iter()
                .map(|factor| substitute_dim(factor, substitutions, depth + 1))
                .collect(),
        }),
        Dim::Expr(DimExpr::Sum { terms }) => Dim::Expr(DimExpr::Sum {
            terms: terms
                .iter()
                .map(|term| substitute_dim(term, substitutions, depth + 1))
                .collect(),
        }),
        Dim::Expr(DimExpr::Quotient {
            numerator,
            denominator,
        }) => Dim::Expr(DimExpr::Quotient {
            numerator: Box::new(substitute_dim(numerator, substitutions, depth + 1)),
            denominator: Box::new(substitute_dim(denominator, substitutions, depth + 1)),
        }),
        _ => dim.clone(),
    }
}

fn node_location(node: &crate::ir::Node, index: usize) -> String {
    if node.name.is_empty() {
        format!("node#{index}")
    } else {
        node.name.clone()
    }
}

fn validate_graph(graph: &Graph) -> (Vec<usize>, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    if graph.ir_version != 1 {
        diagnostics.push(Diagnostic::new(
            DiagnosticCode::InvalidGraph,
            None,
            format!(
                "unsupported graph IR version {}; supported version is 1",
                graph.ir_version
            ),
        ));
    }

    let mut definitions = BTreeMap::<String, Option<usize>>::new();
    for input in &graph.inputs {
        if input.name.is_empty() || definitions.insert(input.name.clone(), None).is_some() {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidGraph,
                None,
                format!("input `{}` is empty or defined more than once", input.name),
            ));
        }
        validate_tensor(&input.tensor, &input.name, &mut diagnostics);
    }
    for (name, constant) in &graph.initializers {
        if name.is_empty() || definitions.insert(name.clone(), None).is_some() {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidGraph,
                None,
                format!("initializer `{name}` is empty or duplicates an existing value"),
            ));
        }
        let count = constant
            .shape
            .iter()
            .try_fold(1u64, |n, d| n.checked_mul(*d));
        if count != Some(constant.values.len() as u64) {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidConstant,
                None,
                format!(
                    "initializer `{name}` has {} values but shape {:?} requires {}",
                    constant.values.len(),
                    constant.shape,
                    count.map_or_else(
                        || "an overflowing element count".to_string(),
                        |n| n.to_string()
                    )
                ),
            ));
        }
        for (index, value) in constant.values.iter().enumerate() {
            if !constant_value_matches(value, &constant.dtype) {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::InvalidConstant,
                    None,
                    format!(
                        "initializer `{name}` value {index} is incompatible with dtype {:?}",
                        constant.dtype
                    ),
                ));
                break;
            }
        }
    }
    for (name, tensor) in &graph.value_info {
        validate_tensor(tensor, name, &mut diagnostics);
    }

    let mut node_names = BTreeSet::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        let location = node_location(node, index);
        if !node.name.is_empty() && !node_names.insert(node.name.clone()) {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidGraph,
                Some(location.clone()),
                "node names must be unique",
            ));
        }
        if node.op.is_empty() || node.outputs.is_empty() {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidGraph,
                Some(location.clone()),
                "node must name an operator and at least one output",
            ));
        }
        for output in &node.outputs {
            if output.is_empty() || definitions.insert(output.clone(), Some(index)).is_some() {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::InvalidGraph,
                    Some(location.clone()),
                    format!("output `{output}` is empty or has multiple producers"),
                ));
            }
        }
    }
    for node in &graph.nodes {
        let location = node_location(
            node,
            graph
                .nodes
                .iter()
                .position(|n| std::ptr::eq(n, node))
                .unwrap_or(0),
        );
        for input in &node.inputs {
            if input.is_empty() {
                continue;
            }
            if !definitions.contains_key(input) {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::InvalidGraph,
                    Some(location.clone()),
                    format!(
                        "input value `{input}` has no graph input, initializer, or node producer"
                    ),
                ));
            }
        }
    }
    let mut graph_outputs = BTreeSet::new();
    for output in &graph.outputs {
        if !graph_outputs.insert(output) {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidGraph,
                None,
                format!("graph output `{output}` appears more than once"),
            ));
        }
        if !definitions.contains_key(output) {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidGraph,
                None,
                format!("graph output `{output}` is not defined"),
            ));
        }
    }
    for name in graph.value_info.keys() {
        if !definitions.contains_key(name) {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidGraph,
                None,
                format!("value_info references undefined value `{name}`"),
            ));
        }
    }

    let mut indegree = vec![0usize; graph.nodes.len()];
    let mut consumers = vec![BTreeSet::<usize>::new(); graph.nodes.len()];
    let producer_by_value: BTreeMap<String, usize> = definitions
        .iter()
        .filter_map(|(name, producer)| producer.map(|index| (name.clone(), index)))
        .collect();
    for (consumer, node) in graph.nodes.iter().enumerate() {
        let dependencies: BTreeSet<usize> = node
            .inputs
            .iter()
            .filter_map(|name| producer_by_value.get(name).copied())
            .collect();
        indegree[consumer] = dependencies.len();
        for producer in dependencies {
            consumers[producer].insert(consumer);
        }
    }
    let mut ready = BTreeSet::new();
    for (index, count) in indegree.iter().enumerate() {
        if *count == 0 {
            ready.insert(index);
        }
    }
    let mut order = Vec::with_capacity(graph.nodes.len());
    while let Some(index) = ready.pop_first() {
        order.push(index);
        for consumer in &consumers[index] {
            indegree[*consumer] -= 1;
            if indegree[*consumer] == 0 {
                ready.insert(*consumer);
            }
        }
    }
    if order.len() != graph.nodes.len() {
        let remaining: BTreeSet<usize> = (0..graph.nodes.len())
            .filter(|index| indegree[*index] > 0)
            .collect();
        let cycle = find_cycle(&consumers, &remaining, &graph.nodes);
        let description = if cycle.is_empty() {
            "dependency cycle detected".to_string()
        } else {
            format!("dependency cycle detected: {}", cycle.join(" -> "))
        };
        diagnostics.push(Diagnostic::new(
            DiagnosticCode::InvalidGraph,
            None,
            description,
        ));
    }
    (order, diagnostics)
}

fn validate_tensor(tensor: &TensorType, value: &str, diagnostics: &mut Vec<Diagnostic>) {
    if tensor
        .shape
        .as_ref()
        .is_some_and(|shape| shape.iter().any(dim_has_empty_symbol))
    {
        diagnostics.push(Diagnostic::new(
            DiagnosticCode::InvalidGraph,
            None,
            format!("shape for `{value}` contains an empty symbolic dimension name"),
        ));
    }
    if let Some(layout) = &tensor.layout {
        if layout.name.is_empty() {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidGraph,
                None,
                format!("layout for `{value}` has an empty name"),
            ));
        }
        if let Some(shape) = &tensor.shape {
            if layout.axis_order.len() != shape.len() {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::InvalidGraph,
                    None,
                    format!(
                        "layout for `{value}` has {} axes for rank {}",
                        layout.axis_order.len(),
                        shape.len()
                    ),
                ));
            }
            let unique: BTreeSet<&String> = layout.axis_order.iter().collect();
            if unique.len() != layout.axis_order.len() {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::InvalidGraph,
                    None,
                    format!("layout for `{value}` contains duplicate axes"),
                ));
            }
        }
    }
}

fn dim_has_empty_symbol(dim: &Dim) -> bool {
    match dim {
        Dim::Symbol(name) => name.is_empty(),
        Dim::Expr(DimExpr::Broadcast { left, right }) => {
            dim_has_empty_symbol(left) || dim_has_empty_symbol(right)
        }
        Dim::Expr(DimExpr::ConvOutput { input, kernel, .. }) => {
            dim_has_empty_symbol(input) || dim_has_empty_symbol(kernel)
        }
        Dim::Expr(DimExpr::CeilDiv { value, .. }) => dim_has_empty_symbol(value),
        Dim::Expr(DimExpr::Product { factors }) => factors.iter().any(dim_has_empty_symbol),
        Dim::Expr(DimExpr::Sum { terms }) => terms.iter().any(dim_has_empty_symbol),
        Dim::Expr(DimExpr::Quotient {
            numerator,
            denominator,
        }) => dim_has_empty_symbol(numerator) || dim_has_empty_symbol(denominator),
        _ => false,
    }
}

fn constant_value_matches(value: &serde_json::Value, dtype: &DType) -> bool {
    match dtype {
        DType::F16 | DType::Bf16 | DType::F32 | DType::F64 => value.as_f64().is_some(),
        DType::I8 => value.as_i64().is_some_and(|v| i8::try_from(v).is_ok()),
        DType::I16 => value.as_i64().is_some_and(|v| i16::try_from(v).is_ok()),
        DType::I32 => value.as_i64().is_some_and(|v| i32::try_from(v).is_ok()),
        DType::I64 => value.as_i64().is_some(),
        DType::U8 => value.as_u64().is_some_and(|v| u8::try_from(v).is_ok()),
        DType::U16 => value.as_u64().is_some_and(|v| u16::try_from(v).is_ok()),
        DType::U32 => value.as_u64().is_some_and(|v| u32::try_from(v).is_ok()),
        DType::U64 => value.as_u64().is_some(),
        DType::Bool => value.is_boolean(),
        DType::String => value.is_string(),
    }
}

fn find_cycle(
    consumers: &[BTreeSet<usize>],
    remaining: &BTreeSet<usize>,
    nodes: &[crate::ir::Node],
) -> Vec<String> {
    fn visit(
        current: usize,
        consumers: &[BTreeSet<usize>],
        remaining: &BTreeSet<usize>,
        states: &mut [u8],
        stack: &mut Vec<usize>,
        nodes: &[crate::ir::Node],
    ) -> Option<Vec<String>> {
        states[current] = 1;
        stack.push(current);
        for next in consumers[current]
            .iter()
            .filter(|index| remaining.contains(index))
        {
            if states[*next] == 0 {
                if let Some(cycle) = visit(*next, consumers, remaining, states, stack, nodes) {
                    return Some(cycle);
                }
            } else if states[*next] == 1 {
                let start = stack.iter().position(|index| index == next).unwrap_or(0);
                let mut cycle: Vec<String> = stack[start..]
                    .iter()
                    .map(|index| node_location(&nodes[*index], *index))
                    .collect();
                cycle.push(node_location(&nodes[*next], *next));
                return Some(cycle);
            }
        }
        stack.pop();
        states[current] = 2;
        None
    }
    let mut states = vec![0; nodes.len()];
    let mut stack = Vec::new();
    for index in remaining {
        if states[*index] == 0 {
            if let Some(cycle) = visit(*index, consumers, remaining, &mut states, &mut stack, nodes)
            {
                return cycle;
            }
        }
    }
    Vec::new()
}
