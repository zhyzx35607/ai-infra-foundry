use crate::ir::{Expr, Instruction, Operand, Program, Terminator};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::{self, Display, Formatter};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Location {
    Register(usize),
    Spill(usize),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveInterval {
    pub variable: String,
    pub start: usize,
    pub end: usize,
    pub location: Location,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MachineOperand {
    Register(usize),
    Immediate(i32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MachineKind {
    Nop,
    Const {
        dst: usize,
        value: i32,
    },
    Move {
        dst: usize,
        src: usize,
    },
    Add {
        dst: usize,
        left: MachineOperand,
        right: MachineOperand,
    },
    Sub {
        dst: usize,
        left: MachineOperand,
        right: MachineOperand,
    },
    Mul {
        dst: usize,
        left: MachineOperand,
        right: MachineOperand,
    },
    Load {
        dst: usize,
        slot: usize,
    },
    Store {
        slot: usize,
        src: usize,
    },
    Jump {
        target: usize,
    },
    BranchNonZero {
        cond: MachineOperand,
        then_target: usize,
        else_target: usize,
    },
    Return {
        src: MachineOperand,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineOp {
    pub kind: MachineKind,
    /// Fuel is charged once for each source-level instruction or terminator.
    /// Spill loads and stores introduced around it are zero-cost.
    pub consumes_fuel: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoweredProgram {
    pub register_count: usize,
    pub spill_slots: usize,
    pub entry_pc: usize,
    pub inputs: Vec<(String, Location)>,
    pub code: Vec<MachineOp>,
    pub intervals: Vec<LiveInterval>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AllocError {
    RegisterBudgetTooSmall(usize),
    InvalidProgram(String),
}

impl Display for AllocError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::RegisterBudgetTooSmall(count) => write!(
                f,
                "register budget {count} is too small; at least two registers are required"
            ),
            Self::InvalidProgram(message) => {
                write!(f, "cannot allocate invalid program: {message}")
            }
        }
    }
}

impl Error for AllocError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockLiveness {
    pub live_in: BTreeSet<String>,
    pub live_out: BTreeSet<String>,
}

/// Compute the standard backwards liveness fixed point over the program CFG.
pub fn compute_liveness(program: &Program) -> Result<Vec<BlockLiveness>, AllocError> {
    let labels = label_indices(program)?;
    let mut uses = Vec::with_capacity(program.blocks.len());
    let mut defs = Vec::with_capacity(program.blocks.len());
    let mut successors = Vec::with_capacity(program.blocks.len());

    for block in &program.blocks {
        let mut block_uses = BTreeSet::new();
        let mut block_defs = BTreeSet::new();
        for instruction in &block.instructions {
            for variable in instruction_uses(instruction) {
                if !block_defs.contains(&variable) {
                    block_uses.insert(variable);
                }
            }
            block_defs.insert(instruction.dst.clone());
        }
        for variable in terminator_uses(&block.terminator) {
            if !block_defs.contains(&variable) {
                block_uses.insert(variable);
            }
        }
        uses.push(block_uses);
        defs.push(block_defs);
        successors.push(terminator_successors(&block.terminator, &labels)?);
    }

    let mut liveness = vec![
        BlockLiveness {
            live_in: BTreeSet::new(),
            live_out: BTreeSet::new(),
        };
        program.blocks.len()
    ];
    loop {
        let mut changed = false;
        for block_index in (0..program.blocks.len()).rev() {
            let mut live_out = BTreeSet::new();
            for &successor in &successors[block_index] {
                live_out.extend(liveness[successor].live_in.iter().cloned());
            }
            let mut live_in = uses[block_index].clone();
            live_in.extend(live_out.difference(&defs[block_index]).cloned());
            if live_in != liveness[block_index].live_in
                || live_out != liveness[block_index].live_out
            {
                liveness[block_index] = BlockLiveness { live_in, live_out };
                changed = true;
            }
        }
        if !changed {
            return Ok(liveness);
        }
    }
}

/// Allocate variables to physical registers and reusable stack slots, then
/// insert the loads and stores required to execute with the requested budget.
pub fn allocate(program: &Program, register_count: usize) -> Result<LoweredProgram, AllocError> {
    if register_count < 2 {
        return Err(AllocError::RegisterBudgetTooSmall(register_count));
    }
    program
        .validate()
        .map_err(|error| AllocError::InvalidProgram(error.0))?;
    let labels = label_indices(program)?;
    let entry_block = labels.get(&program.entry).copied().ok_or_else(|| {
        AllocError::InvalidProgram(format!("unknown entry label {:?}", program.entry))
    })?;
    let liveness = compute_liveness(program)?;
    let (block_starts, term_positions, code_positions) = instruction_positions(program);
    let mut ranges: BTreeMap<String, (usize, usize)> = BTreeMap::new();

    for (block_index, block) in program.blocks.iter().enumerate() {
        for (instruction_index, instruction) in block.instructions.iter().enumerate() {
            let position = code_positions[block_index][instruction_index];
            for variable in instruction_uses(instruction) {
                extend_range(&mut ranges, variable, position, position);
            }
            extend_range(&mut ranges, instruction.dst.clone(), position, position);
        }
        let term_position = term_positions[block_index];
        for variable in terminator_uses(&block.terminator) {
            extend_range(&mut ranges, variable, term_position, term_position);
        }
        for variable in &liveness[block_index].live_in {
            extend_range(
                &mut ranges,
                variable.clone(),
                block_starts[block_index],
                block_starts[block_index],
            );
        }
        for variable in &liveness[block_index].live_out {
            extend_range(&mut ranges, variable.clone(), term_position, term_position);
        }
    }

    // Inputs have values before the entry block starts, including unused inputs.
    let entry_position = block_starts[entry_block];
    for input in &program.inputs {
        extend_range(&mut ranges, input.clone(), entry_position, entry_position);
    }

    let mut sorted: Vec<(String, usize, usize)> = ranges
        .iter()
        .map(|(variable, &(start, end))| (variable.clone(), start, end))
        .collect();
    sorted.sort_by(|left, right| (left.1, left.2, &left.0).cmp(&(right.1, right.2, &right.0)));

    // The final two physical registers are reserved as reload/materialization
    // scratch. With a two-register budget, every value lives in a stack slot.
    let allocatable_registers = register_count.saturating_sub(2);
    let mut locations = linear_scan(&sorted, allocatable_registers);
    let spill_slots = assign_spill_slots(&sorted, &mut locations);

    let intervals = sorted
        .iter()
        .map(|(variable, start, end)| LiveInterval {
            variable: variable.clone(),
            start: *start,
            end: *end,
            location: locations[variable],
        })
        .collect();
    let inputs = program
        .inputs
        .iter()
        .map(|input| {
            locations
                .get(input)
                .copied()
                .map(|location| (input.clone(), location))
                .ok_or_else(|| {
                    AllocError::InvalidProgram(format!("input {input:?} has no live interval"))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut code = Vec::new();
    let mut block_pcs = vec![0; program.blocks.len()];
    let mut patches = Vec::new();
    let scratch_start = register_count - 2;
    for (block_index, block) in program.blocks.iter().enumerate() {
        block_pcs[block_index] = code.len();
        for instruction in &block.instructions {
            lower_instruction(instruction, &locations, scratch_start, &mut code)?;
        }
        lower_terminator(
            &block.terminator,
            &locations,
            scratch_start,
            &mut code,
            &mut patches,
        )?;
    }

    for (pc, patch_kind, label) in patches {
        let target_block = labels.get(&label).copied().ok_or_else(|| {
            AllocError::InvalidProgram(format!("unknown branch target {label:?}"))
        })?;
        let target = block_pcs[target_block];
        match (&mut code[pc].kind, patch_kind) {
            (MachineKind::Jump { target: slot }, PatchKind::Jump) => *slot = target,
            (MachineKind::BranchNonZero { then_target, .. }, PatchKind::Then) => {
                *then_target = target
            }
            (MachineKind::BranchNonZero { else_target, .. }, PatchKind::Else) => {
                *else_target = target
            }
            _ => {
                return Err(AllocError::InvalidProgram(
                    "internal branch patch did not match its instruction".to_string(),
                ));
            }
        }
    }

    Ok(LoweredProgram {
        register_count,
        spill_slots,
        entry_pc: block_pcs[entry_block],
        inputs,
        code,
        intervals,
    })
}

fn label_indices(program: &Program) -> Result<BTreeMap<String, usize>, AllocError> {
    if program.blocks.is_empty() {
        return Err(AllocError::InvalidProgram(
            "program has no blocks".to_string(),
        ));
    }
    let mut labels = BTreeMap::new();
    for (index, block) in program.blocks.iter().enumerate() {
        if labels.insert(block.label.clone(), index).is_some() {
            return Err(AllocError::InvalidProgram(format!(
                "duplicate block label {:?}",
                block.label
            )));
        }
    }
    if !labels.contains_key(&program.entry) {
        return Err(AllocError::InvalidProgram(format!(
            "unknown entry label {:?}",
            program.entry
        )));
    }
    let mut seen_inputs = BTreeSet::new();
    for input in &program.inputs {
        if !seen_inputs.insert(input) {
            return Err(AllocError::InvalidProgram(format!(
                "duplicate input {input:?}"
            )));
        }
    }
    Ok(labels)
}

fn terminator_successors(
    terminator: &Terminator,
    labels: &BTreeMap<String, usize>,
) -> Result<Vec<usize>, AllocError> {
    let target = |label: &str| {
        labels
            .get(label)
            .copied()
            .ok_or_else(|| AllocError::InvalidProgram(format!("unknown branch target {label:?}")))
    };
    match terminator {
        Terminator::Jump(label) => Ok(vec![target(label)?]),
        Terminator::Branch {
            then_label,
            else_label,
            ..
        } => {
            let mut result = vec![target(then_label)?, target(else_label)?];
            result.sort_unstable();
            result.dedup();
            Ok(result)
        }
        Terminator::Return(_) => Ok(Vec::new()),
    }
}

fn instruction_uses(instruction: &Instruction) -> Vec<String> {
    match &instruction.expr {
        Expr::Const(_) => Vec::new(),
        Expr::Copy(operand) => operand_uses(operand),
        Expr::Add(left, right) | Expr::Sub(left, right) | Expr::Mul(left, right) => {
            let mut result = operand_uses(left);
            result.extend(operand_uses(right));
            result
        }
    }
}

fn terminator_uses(terminator: &Terminator) -> Vec<String> {
    match terminator {
        Terminator::Jump(_) => Vec::new(),
        Terminator::Branch { cond, .. } | Terminator::Return(cond) => operand_uses(cond),
    }
}

fn operand_uses(operand: &Operand) -> Vec<String> {
    match operand {
        Operand::Var(variable) => vec![variable.clone()],
        Operand::Imm(_) => Vec::new(),
    }
}

fn instruction_positions(program: &Program) -> (Vec<usize>, Vec<usize>, Vec<Vec<usize>>) {
    let mut block_starts = Vec::with_capacity(program.blocks.len());
    let mut term_positions = Vec::with_capacity(program.blocks.len());
    let mut code_positions = Vec::with_capacity(program.blocks.len());
    let mut position = 0;
    for block in &program.blocks {
        block_starts.push(position);
        let mut block_code_positions = Vec::with_capacity(block.instructions.len());
        for _ in &block.instructions {
            block_code_positions.push(position);
            position += 1;
        }
        term_positions.push(position);
        position += 1;
        code_positions.push(block_code_positions);
    }
    (block_starts, term_positions, code_positions)
}

fn extend_range(
    ranges: &mut BTreeMap<String, (usize, usize)>,
    variable: String,
    start: usize,
    end: usize,
) {
    ranges
        .entry(variable)
        .and_modify(|range| {
            range.0 = range.0.min(start);
            range.1 = range.1.max(end);
        })
        .or_insert((start, end));
}

fn linear_scan(
    sorted: &[(String, usize, usize)],
    register_count: usize,
) -> BTreeMap<String, Location> {
    let mut locations = BTreeMap::new();
    let mut active: Vec<(usize, usize, String)> = Vec::new();
    for (variable, start, end) in sorted {
        active.retain(|(active_end, _, _)| active_end >= start);
        let occupied: BTreeSet<usize> = active.iter().map(|(_, register, _)| *register).collect();
        if let Some(register) = (0..register_count).find(|register| !occupied.contains(register)) {
            locations.insert(variable.clone(), Location::Register(register));
            active.push((*end, register, variable.clone()));
            continue;
        }

        if let Some((furthest_index, (furthest_end, register, furthest_variable))) = active
            .iter()
            .enumerate()
            .max_by_key(|(_, (active_end, _, _))| *active_end)
        {
            if furthest_end > end {
                let register = *register;
                let variable_to_spill = furthest_variable.clone();
                locations.insert(variable_to_spill, Location::Spill(usize::MAX));
                locations.insert(variable.clone(), Location::Register(register));
                active.remove(furthest_index);
                active.push((*end, register, variable.clone()));
                continue;
            }
        }
        locations.insert(variable.clone(), Location::Spill(usize::MAX));
    }
    locations
}

fn assign_spill_slots(
    sorted: &[(String, usize, usize)],
    locations: &mut BTreeMap<String, Location>,
) -> usize {
    let mut slot_ends: Vec<usize> = Vec::new();
    for (variable, start, end) in sorted {
        if !matches!(locations.get(variable), Some(Location::Spill(_))) {
            continue;
        }
        if let Some((slot, slot_end)) = slot_ends
            .iter_mut()
            .enumerate()
            .find(|(_, slot_end)| **slot_end < *start)
        {
            *slot_end = *end;
            locations.insert(variable.clone(), Location::Spill(slot));
        } else {
            let slot = slot_ends.len();
            slot_ends.push(*end);
            locations.insert(variable.clone(), Location::Spill(slot));
        }
    }
    slot_ends.len()
}

#[derive(Clone, Copy)]
enum PatchKind {
    Jump,
    Then,
    Else,
}

fn lower_instruction(
    instruction: &Instruction,
    locations: &BTreeMap<String, Location>,
    scratch_start: usize,
    code: &mut Vec<MachineOp>,
) -> Result<(), AllocError> {
    match &instruction.expr {
        Expr::Const(value) => {
            let destination = location_for(locations, &instruction.dst)?;
            let (register, spill) = destination_register(destination, scratch_start);
            push_op(
                code,
                MachineKind::Const {
                    dst: register,
                    value: *value,
                },
                true,
            );
            if let Some(slot) = spill {
                push_op(
                    code,
                    MachineKind::Store {
                        slot,
                        src: register,
                    },
                    false,
                );
            }
        }
        Expr::Copy(source) => {
            let destination = location_for(locations, &instruction.dst)?;
            let mut loaded = BTreeMap::new();
            let source = materialize_operand(source, locations, scratch_start, &mut loaded, code)?;
            match (destination, source) {
                (Location::Register(dst), MachineOperand::Register(src)) if dst == src => {
                    push_op(code, MachineKind::Nop, true);
                }
                (Location::Register(dst), MachineOperand::Register(src)) => {
                    push_op(code, MachineKind::Move { dst, src }, true);
                }
                (Location::Register(dst), MachineOperand::Immediate(value)) => {
                    push_op(code, MachineKind::Const { dst, value }, true);
                }
                (Location::Spill(slot), MachineOperand::Register(src)) => {
                    push_op(code, MachineKind::Store { slot, src }, true);
                }
                (Location::Spill(slot), MachineOperand::Immediate(value)) => {
                    let register = scratch_start;
                    push_op(
                        code,
                        MachineKind::Const {
                            dst: register,
                            value,
                        },
                        true,
                    );
                    push_op(
                        code,
                        MachineKind::Store {
                            slot,
                            src: register,
                        },
                        false,
                    );
                }
            }
        }
        Expr::Add(left, right) | Expr::Sub(left, right) | Expr::Mul(left, right) => {
            let destination = location_for(locations, &instruction.dst)?;
            let mut loaded = BTreeMap::new();
            let left = materialize_operand(left, locations, scratch_start, &mut loaded, code)?;
            let right = materialize_operand(right, locations, scratch_start, &mut loaded, code)?;
            let (register, spill) = destination_register(destination, scratch_start);
            let kind = match &instruction.expr {
                Expr::Add(_, _) => MachineKind::Add {
                    dst: register,
                    left,
                    right,
                },
                Expr::Sub(_, _) => MachineKind::Sub {
                    dst: register,
                    left,
                    right,
                },
                Expr::Mul(_, _) => MachineKind::Mul {
                    dst: register,
                    left,
                    right,
                },
                _ => unreachable!("matched arithmetic expression"),
            };
            push_op(code, kind, true);
            if let Some(slot) = spill {
                push_op(
                    code,
                    MachineKind::Store {
                        slot,
                        src: register,
                    },
                    false,
                );
            }
        }
    }
    Ok(())
}

fn lower_terminator(
    terminator: &Terminator,
    locations: &BTreeMap<String, Location>,
    scratch_start: usize,
    code: &mut Vec<MachineOp>,
    patches: &mut Vec<(usize, PatchKind, String)>,
) -> Result<(), AllocError> {
    match terminator {
        Terminator::Jump(label) => {
            let pc = code.len();
            push_op(code, MachineKind::Jump { target: usize::MAX }, true);
            patches.push((pc, PatchKind::Jump, label.clone()));
        }
        Terminator::Branch {
            cond,
            then_label,
            else_label,
        } => {
            let cond =
                materialize_operand(cond, locations, scratch_start, &mut BTreeMap::new(), code)?;
            let pc = code.len();
            push_op(
                code,
                MachineKind::BranchNonZero {
                    cond,
                    then_target: usize::MAX,
                    else_target: usize::MAX,
                },
                true,
            );
            patches.push((pc, PatchKind::Then, then_label.clone()));
            patches.push((pc, PatchKind::Else, else_label.clone()));
        }
        Terminator::Return(value) => {
            let value =
                materialize_operand(value, locations, scratch_start, &mut BTreeMap::new(), code)?;
            push_op(code, MachineKind::Return { src: value }, true);
        }
    }
    Ok(())
}

fn materialize_operand(
    operand: &Operand,
    locations: &BTreeMap<String, Location>,
    scratch_start: usize,
    loaded: &mut BTreeMap<String, usize>,
    code: &mut Vec<MachineOp>,
) -> Result<MachineOperand, AllocError> {
    match operand {
        Operand::Imm(value) => Ok(MachineOperand::Immediate(*value)),
        Operand::Var(variable) => match location_for(locations, variable)? {
            Location::Register(register) => Ok(MachineOperand::Register(register)),
            Location::Spill(slot) => {
                let register = if let Some(register) = loaded.get(variable) {
                    *register
                } else {
                    if loaded.len() >= 2 {
                        return Err(AllocError::InvalidProgram(
                            "an instruction requires more than two spilled operands".to_string(),
                        ));
                    }
                    let register = scratch_start + loaded.len();
                    loaded.insert(variable.clone(), register);
                    push_op(
                        code,
                        MachineKind::Load {
                            dst: register,
                            slot,
                        },
                        false,
                    );
                    register
                };
                Ok(MachineOperand::Register(register))
            }
        },
    }
}

fn destination_register(location: Location, scratch_start: usize) -> (usize, Option<usize>) {
    match location {
        Location::Register(register) => (register, None),
        Location::Spill(slot) => (scratch_start, Some(slot)),
    }
}

fn location_for(
    locations: &BTreeMap<String, Location>,
    variable: &str,
) -> Result<Location, AllocError> {
    locations.get(variable).copied().ok_or_else(|| {
        AllocError::InvalidProgram(format!("variable {variable:?} has no allocation interval"))
    })
}

fn push_op(code: &mut Vec<MachineOp>, kind: MachineKind, consumes_fuel: bool) {
    code.push(MachineOp {
        kind,
        consumes_fuel,
    });
}
