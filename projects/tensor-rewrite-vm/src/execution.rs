use crate::graph::{element_count, Graph, GraphError, Node, Op};
use crate::optimize::optimize;
use std::cell::{Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct Tensor {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

impl Tensor {
    pub fn new(shape: Vec<usize>, data: Vec<f32>) -> Result<Self, ExecutionError> {
        let expected = element_count(&shape)?;
        if expected != data.len() {
            return Err(ExecutionError::Input(format!(
                "tensor with shape {:?} has {} values, expected {expected}",
                shape,
                data.len()
            )));
        }
        Ok(Self { shape, data })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionResult {
    pub outputs: HashMap<String, Tensor>,
    pub dispatch_count: usize,
    pub intermediate_allocations: usize,
    pub peak_live_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilationStats {
    pub dispatch_count: usize,
    pub fused_groups: usize,
    pub fused_elementwise_nodes: usize,
    pub planned_intermediate_buffers: usize,
    /// Number of intermediate values assigned to an already-planned scratch slot.
    pub buffer_reuses: usize,
    pub decisions: Vec<String>,
}

enum ReferenceValue<'a> {
    External { shape: &'a [usize], data: &'a [f32] },
    Owned(Tensor),
}

impl ReferenceValue<'_> {
    fn parts(&self) -> (&[usize], &[f32]) {
        match self {
            Self::External { shape, data } => (shape, data),
            Self::Owned(tensor) => (&tensor.shape, &tensor.data),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutionError {
    Graph(String),
    Input(String),
    Runtime(String),
}

impl fmt::Display for ExecutionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Graph(message) | Self::Input(message) | Self::Runtime(message) => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for ExecutionError {}

impl From<GraphError> for ExecutionError {
    fn from(error: GraphError) -> Self {
        Self::Graph(error.to_string())
    }
}

pub fn execute_reference(
    graph: &Graph,
    inputs: &HashMap<String, Tensor>,
) -> Result<ExecutionResult, ExecutionError> {
    let inferred = graph.infer()?;
    validate_inputs(graph, inputs)?;
    let needed = needed_values(graph);
    let commands: Vec<&Node> = graph
        .nodes
        .iter()
        .filter(|node| needed.contains(&node.id))
        .collect();
    let last_use = command_last_uses(&commands);
    let input_bytes = external_bytes(graph, inputs)?;
    let mut peak_live_bytes = input_bytes;
    let mut live_bytes = input_bytes;
    let mut retained_output_bytes = 0usize;
    let mut values = HashMap::<String, ReferenceValue<'_>>::new();
    for input in &graph.inputs {
        let tensor = &inputs[&input.name];
        values.insert(
            input.name.clone(),
            ReferenceValue::External {
                shape: &tensor.shape,
                data: &tensor.data,
            },
        );
    }
    for constant in &graph.constants {
        values.insert(
            constant.name.clone(),
            ReferenceValue::External {
                shape: &constant.shape,
                data: &constant.data,
            },
        );
    }
    let mut outputs = HashMap::new();
    let output_names: HashSet<&str> = graph.outputs.iter().map(String::as_str).collect();
    let mut intermediate_allocations = 0usize;

    for (index, node) in commands.iter().enumerate() {
        let output_shape = inferred
            .shapes
            .get(&node.id)
            .expect("inferred graph contains each node")
            .clone();
        let result = execute_node(node, &output_shape, &values)?;
        let result_bytes = tensor_bytes(&result)?;
        let is_output = output_names.contains(node.id.as_str());
        let has_consumer = last_use.contains_key(&node.id);
        if is_output && !has_consumer {
            retained_output_bytes = retained_output_bytes
                .checked_add(result_bytes)
                .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?;
            outputs.insert(node.id.clone(), result);
        } else {
            live_bytes = live_bytes
                .checked_add(result_bytes)
                .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?;
            if !is_output || has_consumer {
                intermediate_allocations += 1;
            }
            values.insert(node.id.clone(), ReferenceValue::Owned(result));
            if is_output {
                let tensor = match values.get(&node.id).expect("just inserted output") {
                    ReferenceValue::Owned(tensor) => tensor,
                    ReferenceValue::External { .. } => unreachable!("node output is owned"),
                };
                outputs.insert(node.id.clone(), tensor.clone());
                retained_output_bytes = retained_output_bytes
                    .checked_add(result_bytes)
                    .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?;
            }
        }
        peak_live_bytes = peak_live_bytes.max(
            live_bytes
                .checked_add(retained_output_bytes)
                .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?,
        );
        for input in node.op.inputs() {
            if last_use.get(input) == Some(&index) {
                if let Some(ReferenceValue::Owned(tensor)) = values.remove(input) {
                    live_bytes = live_bytes.saturating_sub(tensor_bytes(&tensor)?);
                }
            }
        }
    }
    add_source_outputs(graph, inputs, &mut outputs)?;
    let source_outputs_bytes = source_output_bytes(graph)?;
    peak_live_bytes = peak_live_bytes.max(
        live_bytes
            .checked_add(retained_output_bytes)
            .and_then(|bytes| bytes.checked_add(source_outputs_bytes))
            .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?,
    );

    Ok(ExecutionResult {
        outputs,
        dispatch_count: commands.len(),
        intermediate_allocations,
        peak_live_bytes,
    })
}

pub fn execute_optimized(
    graph: &Graph,
    inputs: &HashMap<String, Tensor>,
) -> Result<ExecutionResult, ExecutionError> {
    let optimized = optimize(graph)?;
    execute_optimized_graph(&optimized.graph, inputs)
}

pub fn execute_optimized_graph(
    graph: &Graph,
    inputs: &HashMap<String, Tensor>,
) -> Result<ExecutionResult, ExecutionError> {
    let inferred = graph.infer()?;
    validate_inputs(graph, inputs)?;
    let needed = needed_values(graph);
    let selected_nodes: Vec<&Node> = graph
        .nodes
        .iter()
        .filter(|node| needed.contains(&node.id))
        .collect();
    let output_names: HashSet<&str> = graph.outputs.iter().map(String::as_str).collect();
    let commands = compile_commands(&selected_nodes, &output_names);
    let last_use = command_last_uses_commands(&commands);
    let slot_plan = plan_slots(&commands, &last_use, &output_names, &inferred.shapes)?;
    let slot_buffers: Vec<RefCell<Vec<f32>>> = slot_plan
        .slot_capacities
        .iter()
        .map(|&capacity| RefCell::new(Vec::with_capacity(capacity)))
        .collect();

    let mut sources = HashMap::<String, SourceLocation>::new();
    for input in &graph.inputs {
        sources.insert(input.name.clone(), SourceLocation::External);
    }
    for constant in &graph.constants {
        sources.insert(constant.name.clone(), SourceLocation::External);
    }
    for (command_index, command) in commands.iter().enumerate() {
        if let Some(slot) = slot_plan.output_slots[command_index] {
            sources.insert(command.output.clone(), SourceLocation::Slot(slot));
        }
    }

    let input_bytes = external_bytes(graph, inputs)?;
    let mut live_slot_bytes = 0usize;
    let mut retained_output_bytes = 0usize;
    let mut peak_live_bytes = input_bytes;
    let mut outputs = HashMap::new();

    for (index, command) in commands.iter().enumerate() {
        let output_shape = inferred
            .shapes
            .get(&command.output)
            .expect("inferred graph contains each command output")
            .clone();
        let output_elements = element_count(&output_shape)?;
        let source_data = resolve_sources(&command.inputs, &sources, graph, inputs, &slot_buffers)?;
        let input_slices: Vec<&[f32]> = source_data.iter().map(SourceData::as_slice).collect();
        let input_shapes: Vec<&[usize]> = command
            .inputs
            .iter()
            .map(|name| {
                inferred
                    .shapes
                    .get(name)
                    .expect("validated command input has inferred shape")
                    .as_slice()
            })
            .collect();
        let is_returned_output = output_names.contains(command.output.as_str());
        let direct_output = is_returned_output && slot_plan.output_slots[index].is_none();
        if direct_output {
            let mut result = vec![0.0; output_elements];
            execute_command(
                command,
                &input_slices,
                &input_shapes,
                &output_shape,
                &mut result,
            )?;
            retained_output_bytes = retained_output_bytes
                .checked_add(byte_len(output_elements)?)
                .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?;
            outputs.insert(
                command.output.clone(),
                Tensor {
                    shape: output_shape,
                    data: result,
                },
            );
        } else {
            let slot = slot_plan.output_slots[index]
                .expect("non-terminal command outputs receive a scratch slot");
            let mut target = slot_buffers[slot].borrow_mut();
            target.resize(output_elements, 0.0);
            execute_command(
                command,
                &input_slices,
                &input_shapes,
                &output_shape,
                &mut target,
            )?;
            drop(target);
            live_slot_bytes = live_slot_bytes
                .checked_add(byte_len(output_elements)?)
                .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?;
            if is_returned_output {
                outputs.insert(
                    command.output.clone(),
                    Tensor {
                        shape: output_shape.clone(),
                        data: slot_buffers[slot].borrow().clone(),
                    },
                );
                retained_output_bytes = retained_output_bytes
                    .checked_add(byte_len(output_elements)?)
                    .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?;
            }
        }
        peak_live_bytes = peak_live_bytes.max(
            input_bytes
                .checked_add(live_slot_bytes)
                .and_then(|bytes| bytes.checked_add(retained_output_bytes))
                .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?,
        );
        for input in &command.inputs {
            if last_use.get(input) == Some(&index)
                && matches!(sources.remove(input), Some(SourceLocation::Slot(_)))
            {
                let input_elements = element_count(
                    inferred
                        .shapes
                        .get(input)
                        .expect("validated command input has inferred shape"),
                )?;
                live_slot_bytes = live_slot_bytes.saturating_sub(byte_len(input_elements)?);
            }
        }
    }
    add_source_outputs(graph, inputs, &mut outputs)?;
    let source_outputs_bytes = source_output_bytes(graph)?;
    peak_live_bytes = peak_live_bytes.max(
        input_bytes
            .checked_add(live_slot_bytes)
            .and_then(|bytes| bytes.checked_add(retained_output_bytes))
            .and_then(|bytes| bytes.checked_add(source_outputs_bytes))
            .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))?,
    );

    Ok(ExecutionResult {
        outputs,
        dispatch_count: commands.len(),
        intermediate_allocations: slot_plan.slot_capacities.len(),
        peak_live_bytes,
    })
}

pub fn compilation_stats(graph: &Graph) -> Result<CompilationStats, ExecutionError> {
    let inferred = graph.infer()?;
    let needed = needed_values(graph);
    let nodes: Vec<&Node> = graph
        .nodes
        .iter()
        .filter(|node| needed.contains(&node.id))
        .collect();
    let output_names: HashSet<&str> = graph.outputs.iter().map(String::as_str).collect();
    let commands = compile_commands(&nodes, &output_names);
    let last_use = command_last_uses_commands(&commands);
    let slots = plan_slots(&commands, &last_use, &output_names, &inferred.shapes)?;
    let intermediate_values = slots
        .output_slots
        .iter()
        .filter(|slot| slot.is_some())
        .count();
    let buffer_reuses = intermediate_values.saturating_sub(slots.slot_capacities.len());
    let mut fused_groups = 0;
    let mut fused_elementwise_nodes = 0;
    let mut decisions = Vec::new();
    if buffer_reuses > 0 {
        decisions.push(format!(
            "reused {buffer_reuses} scratch buffer slot(s) across {intermediate_values} intermediate values"
        ));
    }
    for command in &commands {
        if let CommandKind::Elementwise(instructions, _) = &command.kind {
            let operator_count = instructions
                .iter()
                .filter(|instruction| matches!(instruction, Instruction::Add | Instruction::Mul))
                .count();
            if operator_count > 1 {
                fused_groups += 1;
                fused_elementwise_nodes += operator_count - 1;
                decisions.push(format!(
                    "fused {operator_count} elementwise operators at '{}' into one bytecode dispatch",
                    command.output
                ));
            }
        }
    }
    Ok(CompilationStats {
        dispatch_count: commands.len(),
        fused_groups,
        fused_elementwise_nodes,
        planned_intermediate_buffers: slots.slot_capacities.len(),
        buffer_reuses,
        decisions,
    })
}

#[derive(Clone, Debug)]
enum CommandKind {
    Elementwise(Vec<Instruction>, Vec<String>),
    Reshape,
    Transpose(Vec<usize>),
    ReduceSum { axes: Vec<usize>, keep_dims: bool },
    MatMul,
}

#[derive(Clone, Debug)]
struct Command {
    output: String,
    kind: CommandKind,
    inputs: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
enum Instruction {
    Load(usize),
    Add,
    Mul,
}

#[derive(Clone, Copy, Debug)]
enum SourceLocation {
    External,
    Slot(usize),
}

enum SourceData<'a> {
    External(&'a [f32]),
    Slot(Ref<'a, Vec<f32>>),
}

impl SourceData<'_> {
    fn as_slice(&self) -> &[f32] {
        match self {
            Self::External(data) => data,
            Self::Slot(data) => data,
        }
    }
}

struct SlotPlan {
    output_slots: Vec<Option<usize>>,
    slot_capacities: Vec<usize>,
}

fn compile_commands(nodes: &[&Node], outputs: &HashSet<&str>) -> Vec<Command> {
    let mut consumers = HashMap::<String, Vec<usize>>::new();
    let node_indices: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    for (index, node) in nodes.iter().enumerate() {
        for input in node.op.inputs() {
            consumers.entry(input.to_owned()).or_default().push(index);
        }
    }
    let inlineable: HashSet<String> = nodes
        .iter()
        .filter(|node| {
            node.op.is_elementwise()
                && !outputs.contains(node.id.as_str())
                && consumers
                    .get(&node.id)
                    .is_some_and(|uses| uses.len() == 1 && nodes[uses[0]].op.is_elementwise())
        })
        .map(|node| node.id.clone())
        .collect();
    let mut commands = Vec::new();
    for node in nodes {
        if inlineable.contains(&node.id) {
            continue;
        }
        let kind = match &node.op {
            Op::Add { .. } | Op::Mul { .. } => {
                let mut instructions = Vec::new();
                let mut external_inputs = Vec::new();
                let mut input_indices = HashMap::new();
                emit_operation_expression(
                    node,
                    nodes,
                    &node_indices,
                    &inlineable,
                    &mut instructions,
                    &mut external_inputs,
                    &mut input_indices,
                );
                CommandKind::Elementwise(instructions, external_inputs)
            }
            Op::Reshape { .. } => CommandKind::Reshape,
            Op::Transpose { axes, .. } => CommandKind::Transpose(axes.clone()),
            Op::ReduceSum {
                axes, keep_dims, ..
            } => CommandKind::ReduceSum {
                axes: axes.clone(),
                keep_dims: *keep_dims,
            },
            Op::MatMul { .. } => CommandKind::MatMul,
        };
        let command_inputs = match &kind {
            CommandKind::Elementwise(_, inputs) => inputs.clone(),
            _ => node.op.inputs().into_iter().map(str::to_owned).collect(),
        };
        commands.push(Command {
            output: node.id.clone(),
            kind,
            inputs: command_inputs,
        });
    }
    commands
}

impl Op {
    fn is_elementwise(&self) -> bool {
        matches!(self, Self::Add { .. } | Self::Mul { .. })
    }
}

fn emit_operation_expression(
    node: &Node,
    nodes: &[&Node],
    node_indices: &HashMap<&str, usize>,
    inlineable: &HashSet<String>,
    instructions: &mut Vec<Instruction>,
    external_inputs: &mut Vec<String>,
    input_indices: &mut HashMap<String, usize>,
) {
    match &node.op {
        Op::Add { lhs, rhs } => {
            emit_operand(
                lhs,
                nodes,
                node_indices,
                inlineable,
                instructions,
                external_inputs,
                input_indices,
            );
            emit_operand(
                rhs,
                nodes,
                node_indices,
                inlineable,
                instructions,
                external_inputs,
                input_indices,
            );
            instructions.push(Instruction::Add);
        }
        Op::Mul { lhs, rhs } => {
            emit_operand(
                lhs,
                nodes,
                node_indices,
                inlineable,
                instructions,
                external_inputs,
                input_indices,
            );
            emit_operand(
                rhs,
                nodes,
                node_indices,
                inlineable,
                instructions,
                external_inputs,
                input_indices,
            );
            instructions.push(Instruction::Mul);
        }
        _ => unreachable!("root expression is elementwise"),
    }
}

fn emit_operand(
    value: &str,
    nodes: &[&Node],
    node_indices: &HashMap<&str, usize>,
    inlineable: &HashSet<String>,
    instructions: &mut Vec<Instruction>,
    external_inputs: &mut Vec<String>,
    input_indices: &mut HashMap<String, usize>,
) {
    if let Some(&node_index) = node_indices.get(value) {
        let node = nodes[node_index];
        if inlineable.contains(value) {
            emit_operation_expression(
                node,
                nodes,
                node_indices,
                inlineable,
                instructions,
                external_inputs,
                input_indices,
            );
            return;
        }
    }
    let input_index = *input_indices.entry(value.to_owned()).or_insert_with(|| {
        external_inputs.push(value.to_owned());
        external_inputs.len() - 1
    });
    instructions.push(Instruction::Load(input_index));
}

fn plan_slots(
    commands: &[Command],
    last_use: &HashMap<String, usize>,
    outputs: &HashSet<&str>,
    shapes: &HashMap<String, Vec<usize>>,
) -> Result<SlotPlan, ExecutionError> {
    let mut output_slots = vec![None; commands.len()];
    let mut slot_capacities = Vec::new();
    let mut active = Vec::<(usize, usize)>::new();
    let mut free = Vec::<usize>::new();
    for (index, command) in commands.iter().enumerate() {
        let mut retained = Vec::new();
        for (slot, end) in active.drain(..) {
            if end < index {
                free.push(slot);
            } else {
                retained.push((slot, end));
            }
        }
        active = retained;
        if outputs.contains(command.output.as_str())
            && last_use.get(&command.output).copied().unwrap_or(index) <= index
        {
            continue;
        }
        let elements = element_count(
            shapes
                .get(&command.output)
                .ok_or_else(|| ExecutionError::Runtime("missing output shape".into()))?,
        )?;
        let slot = free.pop().unwrap_or_else(|| {
            slot_capacities.push(0);
            slot_capacities.len() - 1
        });
        slot_capacities[slot] = slot_capacities[slot].max(elements);
        output_slots[index] = Some(slot);
        active.push((slot, *last_use.get(&command.output).unwrap_or(&index)));
    }
    Ok(SlotPlan {
        output_slots,
        slot_capacities,
    })
}

fn apply_binary(
    stack: &mut Vec<f32>,
    operation: fn(f32, f32) -> f32,
) -> Result<(), ExecutionError> {
    let rhs = stack
        .pop()
        .ok_or_else(|| ExecutionError::Runtime("bytecode stack underflow".into()))?;
    let lhs = stack
        .pop()
        .ok_or_else(|| ExecutionError::Runtime("bytecode stack underflow".into()))?;
    stack.push(operation(lhs, rhs));
    Ok(())
}

fn execute_node(
    node: &Node,
    output_shape: &[usize],
    values: &HashMap<String, ReferenceValue<'_>>,
) -> Result<Tensor, ExecutionError> {
    let output_elements = element_count(output_shape)?;
    let output = match &node.op {
        Op::Add { lhs, rhs } | Op::Mul { lhs, rhs } => {
            let (left_shape, left_data) = get_value(values, lhs)?;
            let (right_shape, right_data) = get_value(values, rhs)?;
            let instructions = if matches!(node.op, Op::Add { .. }) {
                vec![Instruction::Load(0), Instruction::Load(1), Instruction::Add]
            } else {
                vec![Instruction::Load(0), Instruction::Load(1), Instruction::Mul]
            };
            let mut data = vec![0.0; output_elements];
            let shapes = vec![left_shape, right_shape];
            let slices = vec![left_data, right_data];
            eval_elementwise_broadcast(&instructions, &slices, &shapes, output_shape, &mut data)?;
            data
        }
        Op::Reshape { input, .. } => {
            let (_, source_data) = get_value(values, input)?;
            if source_data.len() != output_elements {
                return Err(ExecutionError::Runtime("invalid reshape size".into()));
            }
            source_data.to_vec()
        }
        Op::Transpose { input, axes } => {
            let (source_shape, source_data) = get_value(values, input)?;
            let mut output = vec![0.0; output_elements];
            transpose_into(source_data, source_shape, axes, output_shape, &mut output)?;
            output
        }
        Op::ReduceSum {
            input,
            axes,
            keep_dims,
        } => {
            let (source_shape, source_data) = get_value(values, input)?;
            let mut output = vec![0.0; output_elements];
            reduce_sum_into(
                source_data,
                source_shape,
                axes,
                *keep_dims,
                output_shape,
                &mut output,
            )?;
            output
        }
        Op::MatMul { lhs, rhs } => {
            let (left_shape, left_data) = get_value(values, lhs)?;
            let (right_shape, right_data) = get_value(values, rhs)?;
            let mut output = vec![0.0; output_elements];
            matmul_into(
                left_data,
                left_shape,
                right_data,
                right_shape,
                output_shape,
                &mut output,
            )?;
            output
        }
    };
    Ok(Tensor {
        shape: output_shape.to_vec(),
        data: output,
    })
}

fn eval_elementwise_broadcast(
    instructions: &[Instruction],
    inputs: &[&[f32]],
    input_shapes: &[&[usize]],
    output_shape: &[usize],
    output: &mut [f32],
) -> Result<(), ExecutionError> {
    if output.is_empty() {
        return Ok(());
    }
    let broadcast_strides: Vec<Vec<usize>> = input_shapes
        .iter()
        .map(|shape| aligned_broadcast_strides(shape, output_shape))
        .collect::<Result<_, _>>()?;
    let mut stack = Vec::with_capacity(instructions.len());
    for (linear_index, result) in output.iter_mut().enumerate() {
        stack.clear();
        for instruction in instructions {
            match *instruction {
                Instruction::Load(input_index) => {
                    let strides = broadcast_strides.get(input_index).ok_or_else(|| {
                        ExecutionError::Runtime("bytecode references missing input".into())
                    })?;
                    let offset = broadcast_offset(linear_index, output_shape, strides);
                    let value = inputs
                        .get(input_index)
                        .and_then(|input| input.get(offset))
                        .copied()
                        .ok_or_else(|| {
                            ExecutionError::Runtime("broadcast input index out of bounds".into())
                        })?;
                    stack.push(value);
                }
                Instruction::Add => apply_binary(&mut stack, add_f32)?,
                Instruction::Mul => apply_binary(&mut stack, mul_f32)?,
            }
        }
        if stack.len() != 1 {
            return Err(ExecutionError::Runtime(
                "invalid elementwise bytecode stack".into(),
            ));
        }
        *result = stack[0];
    }
    Ok(())
}

fn add_f32(lhs: f32, rhs: f32) -> f32 {
    lhs + rhs
}

fn mul_f32(lhs: f32, rhs: f32) -> f32 {
    lhs * rhs
}

fn aligned_broadcast_strides(
    input_shape: &[usize],
    output_shape: &[usize],
) -> Result<Vec<usize>, ExecutionError> {
    if input_shape.len() > output_shape.len() {
        return Err(ExecutionError::Runtime(
            "input rank exceeds output rank".into(),
        ));
    }
    let mut strides = vec![0; output_shape.len()];
    let mut stride = 1usize;
    for axis in (0..input_shape.len()).rev() {
        let output_axis = output_shape.len() - input_shape.len() + axis;
        let input_dimension = input_shape[axis];
        if input_dimension != 1 && input_dimension != output_shape[output_axis] {
            return Err(ExecutionError::Runtime(
                "incompatible broadcast shape".into(),
            ));
        }
        if input_dimension != 1 {
            strides[output_axis] = stride;
        }
        stride = stride
            .checked_mul(input_dimension)
            .ok_or_else(|| ExecutionError::Runtime("input stride overflow".into()))?;
    }
    Ok(strides)
}

fn broadcast_offset(index: usize, output_shape: &[usize], strides: &[usize]) -> usize {
    let mut remainder = index;
    let mut offset = 0usize;
    for axis in (0..output_shape.len()).rev() {
        let dimension = output_shape[axis];
        let coordinate = remainder % dimension;
        remainder /= dimension;
        offset += coordinate * strides[axis];
    }
    offset
}

fn transpose_into(
    input: &[f32],
    input_shape: &[usize],
    axes: &[usize],
    output_shape: &[usize],
    output: &mut [f32],
) -> Result<(), ExecutionError> {
    if axes.len() != input_shape.len() || output.len() != input.len() {
        return Err(ExecutionError::Runtime("invalid transpose shape".into()));
    }
    if output.is_empty() {
        return Ok(());
    }
    let input_strides = contiguous_strides(input_shape)?;
    let output_strides = contiguous_strides(output_shape)?;
    for (output_index, value) in output.iter_mut().enumerate() {
        let mut input_index = 0usize;
        for output_axis in 0..axes.len() {
            let coordinate = if output_shape[output_axis] == 0 {
                0
            } else {
                (output_index / output_strides[output_axis]) % output_shape[output_axis]
            };
            input_index += coordinate * input_strides[axes[output_axis]];
        }
        *value = *input
            .get(input_index)
            .ok_or_else(|| ExecutionError::Runtime("transpose index out of bounds".into()))?;
    }
    Ok(())
}

fn reduce_sum_into(
    input: &[f32],
    input_shape: &[usize],
    axes: &[usize],
    keep_dims: bool,
    output_shape: &[usize],
    output: &mut [f32],
) -> Result<(), ExecutionError> {
    if output.len() != element_count(output_shape)? {
        return Err(ExecutionError::Runtime(
            "reduction output size mismatch".into(),
        ));
    }
    output.fill(0.0);
    if axes.is_empty() {
        if input.len() != output.len() {
            return Err(ExecutionError::Runtime(
                "empty reduction changed shape".into(),
            ));
        }
        output.copy_from_slice(input);
        return Ok(());
    }
    let reduced: HashSet<usize> = axes.iter().copied().collect();
    let output_strides = contiguous_strides(output_shape)?;
    let mut input_coordinates = vec![0usize; input_shape.len()];
    for (linear_index, value) in input.iter().enumerate() {
        let mut remainder = linear_index;
        for axis in (0..input_shape.len()).rev() {
            if input_shape[axis] == 0 {
                input_coordinates[axis] = 0;
            } else {
                input_coordinates[axis] = remainder % input_shape[axis];
                remainder /= input_shape[axis];
            }
        }
        let mut output_index = 0usize;
        let mut output_axis = 0usize;
        for (axis, &coordinate) in input_coordinates.iter().enumerate() {
            if reduced.contains(&axis) {
                if keep_dims {
                    output_axis += 1;
                }
                continue;
            }
            output_index += coordinate * output_strides[output_axis];
            output_axis += 1;
        }
        output[output_index] += *value;
    }
    Ok(())
}

fn matmul_into(
    lhs: &[f32],
    lhs_shape: &[usize],
    rhs: &[f32],
    rhs_shape: &[usize],
    output_shape: &[usize],
    output: &mut [f32],
) -> Result<(), ExecutionError> {
    if lhs_shape.len() != 2 || rhs_shape.len() != 2 || output_shape.len() != 2 {
        return Err(ExecutionError::Runtime(
            "matmul requires rank-two inputs".into(),
        ));
    }
    let (rows, inner, columns) = (lhs_shape[0], lhs_shape[1], rhs_shape[1]);
    if inner != rhs_shape[0] || output_shape != [rows, columns] {
        return Err(ExecutionError::Runtime("matmul shape mismatch".into()));
    }
    if output.len() != element_count(output_shape)? {
        return Err(ExecutionError::Runtime(
            "matmul output size mismatch".into(),
        ));
    }
    for row in 0..rows {
        for column in 0..columns {
            let mut total = 0.0f32;
            for k in 0..inner {
                let product = lhs[row * inner + k] * rhs[k * columns + column];
                total += product;
            }
            output[row * columns + column] = total;
        }
    }
    Ok(())
}

fn contiguous_strides(shape: &[usize]) -> Result<Vec<usize>, ExecutionError> {
    let mut strides = vec![1; shape.len()];
    let mut stride = 1usize;
    for axis in (0..shape.len()).rev() {
        strides[axis] = stride;
        stride = stride
            .checked_mul(shape[axis])
            .ok_or_else(|| ExecutionError::Runtime("stride overflow".into()))?;
    }
    Ok(strides)
}

fn execute_command(
    command: &Command,
    inputs: &[&[f32]],
    input_shapes: &[&[usize]],
    output_shape: &[usize],
    output: &mut [f32],
) -> Result<(), ExecutionError> {
    match &command.kind {
        CommandKind::Elementwise(instructions, _) => {
            eval_elementwise_broadcast(instructions, inputs, input_shapes, output_shape, output)
        }
        CommandKind::Reshape => {
            if inputs.len() != 1 || inputs[0].len() != output.len() {
                return Err(ExecutionError::Runtime("invalid reshape operands".into()));
            }
            output.copy_from_slice(inputs[0]);
            Ok(())
        }
        CommandKind::Transpose(axes) => {
            if inputs.len() != 1 {
                return Err(ExecutionError::Runtime("invalid transpose operands".into()));
            }
            transpose_into(inputs[0], input_shapes[0], axes, output_shape, output)
        }
        CommandKind::ReduceSum { axes, keep_dims } => {
            if inputs.len() != 1 {
                return Err(ExecutionError::Runtime("invalid reduction operands".into()));
            }
            reduce_sum_into(
                inputs[0],
                input_shapes[0],
                axes,
                *keep_dims,
                output_shape,
                output,
            )
        }
        CommandKind::MatMul => {
            if inputs.len() != 2 {
                return Err(ExecutionError::Runtime("invalid matmul operands".into()));
            }
            matmul_into(
                inputs[0],
                input_shapes[0],
                inputs[1],
                input_shapes[1],
                output_shape,
                output,
            )
        }
    }
}

fn resolve_sources<'a>(
    names: &[String],
    locations: &HashMap<String, SourceLocation>,
    graph: &'a Graph,
    inputs: &'a HashMap<String, Tensor>,
    slots: &'a [RefCell<Vec<f32>>],
) -> Result<Vec<SourceData<'a>>, ExecutionError> {
    let mut data = Vec::with_capacity(names.len());
    for name in names {
        match locations.get(name).copied() {
            Some(SourceLocation::External) => {
                if let Some(input) = inputs.get(name) {
                    data.push(SourceData::External(&input.data));
                } else if let Some(constant) =
                    graph.constants.iter().find(|item| item.name == *name)
                {
                    data.push(SourceData::External(&constant.data));
                } else {
                    return Err(ExecutionError::Runtime(format!("missing source '{name}'")));
                }
            }
            Some(SourceLocation::Slot(slot)) => {
                let buffer = slots
                    .get(slot)
                    .ok_or_else(|| ExecutionError::Runtime("invalid scratch slot".into()))?
                    .borrow();
                data.push(SourceData::Slot(buffer));
            }
            None => return Err(ExecutionError::Runtime(format!("missing source '{name}'"))),
        }
    }
    Ok(data)
}

fn command_last_uses(commands: &[&Node]) -> HashMap<String, usize> {
    let mut last_use = HashMap::new();
    for (index, node) in commands.iter().enumerate() {
        for input in node.op.inputs() {
            last_use.insert(input.to_owned(), index);
        }
    }
    last_use
}

fn command_last_uses_commands(commands: &[Command]) -> HashMap<String, usize> {
    let mut last_use = HashMap::new();
    for (index, command) in commands.iter().enumerate() {
        for input in &command.inputs {
            last_use.insert(input.clone(), index);
        }
    }
    last_use
}

fn needed_values(graph: &Graph) -> HashSet<String> {
    let nodes: HashMap<&str, &Node> = graph
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let mut needed = HashSet::new();
    let mut pending = graph.outputs.clone();
    while let Some(name) = pending.pop() {
        if !needed.insert(name.clone()) {
            continue;
        }
        if let Some(node) = nodes.get(name.as_str()) {
            pending.extend(node.op.inputs().into_iter().map(str::to_owned));
        }
    }
    needed
}

fn validate_inputs(graph: &Graph, inputs: &HashMap<String, Tensor>) -> Result<(), ExecutionError> {
    let expected: HashSet<&str> = graph
        .inputs
        .iter()
        .map(|input| input.name.as_str())
        .collect();
    for input in &graph.inputs {
        let tensor = inputs.get(&input.name).ok_or_else(|| {
            ExecutionError::Input(format!("missing graph input '{}'", input.name))
        })?;
        if tensor.shape != input.shape {
            return Err(ExecutionError::Input(format!(
                "input '{}' has shape {:?}, expected {:?}",
                input.name, tensor.shape, input.shape
            )));
        }
        let expected_elements = element_count(&input.shape)?;
        if tensor.data.len() != expected_elements {
            return Err(ExecutionError::Input(format!(
                "input '{}' has {} values, expected {expected_elements}",
                input.name,
                tensor.data.len()
            )));
        }
    }
    if let Some(extra) = inputs.keys().find(|name| !expected.contains(name.as_str())) {
        return Err(ExecutionError::Input(format!(
            "unexpected graph input '{extra}'"
        )));
    }
    Ok(())
}

fn external_bytes(
    graph: &Graph,
    inputs: &HashMap<String, Tensor>,
) -> Result<usize, ExecutionError> {
    let input_bytes = inputs.values().try_fold(0usize, |total, tensor| {
        total
            .checked_add(tensor_bytes(tensor)?)
            .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))
    })?;
    graph
        .constants
        .iter()
        .try_fold(input_bytes, |total, constant| {
            total
                .checked_add(byte_len(constant.data.len())?)
                .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))
        })
}

fn tensor_bytes(tensor: &Tensor) -> Result<usize, ExecutionError> {
    byte_len(tensor.data.len())
}

fn byte_len(elements: usize) -> Result<usize, ExecutionError> {
    elements
        .checked_mul(std::mem::size_of::<f32>())
        .ok_or_else(|| ExecutionError::Runtime("tensor byte count overflow".into()))
}

fn get_value<'a>(
    values: &'a HashMap<String, ReferenceValue<'a>>,
    name: &str,
) -> Result<(&'a [usize], &'a [f32]), ExecutionError> {
    values
        .get(name)
        .map(ReferenceValue::parts)
        .ok_or_else(|| ExecutionError::Runtime(format!("missing runtime value '{name}'")))
}

fn source_output_bytes(graph: &Graph) -> Result<usize, ExecutionError> {
    graph.outputs.iter().try_fold(0usize, |total, output| {
        let elements = if let Some(input) = graph.inputs.iter().find(|input| input.name == *output)
        {
            element_count(&input.shape)?
        } else if let Some(constant) = graph.constants.iter().find(|item| item.name == *output) {
            constant.data.len()
        } else {
            0
        };
        total
            .checked_add(byte_len(elements)?)
            .ok_or_else(|| ExecutionError::Runtime("live byte count overflow".into()))
    })
}

fn add_source_outputs(
    graph: &Graph,
    inputs: &HashMap<String, Tensor>,
    outputs: &mut HashMap<String, Tensor>,
) -> Result<(), ExecutionError> {
    for output in &graph.outputs {
        if outputs.contains_key(output) {
            continue;
        }
        if let Some(input) = inputs.get(output) {
            outputs.insert(output.clone(), input.clone());
        } else if let Some(constant) = graph.constants.iter().find(|item| item.name == *output) {
            outputs.insert(
                output.clone(),
                Tensor {
                    shape: constant.shape.clone(),
                    data: constant.data.clone(),
                },
            );
        }
    }
    if outputs.len() != graph.outputs.len() {
        return Err(ExecutionError::Runtime(
            "one or more graph outputs were not produced".into(),
        ));
    }
    Ok(())
}
