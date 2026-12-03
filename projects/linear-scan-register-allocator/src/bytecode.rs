//! Checked interpreter for the lowered register-and-spill instruction stream.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::allocator::{Location, LoweredProgram, MachineKind, MachineOp, MachineOperand};
use crate::ir::{ExecutionOutcome, ExecutionResult, TrafficCounters};

pub fn execute_bytecode(
    program: &LoweredProgram,
    inputs: &HashMap<String, i32>,
    fuel_limit: u64,
) -> ExecutionResult {
    if let Err(message) = validate_bytecode(program) {
        return result(
            ExecutionOutcome::InvalidProgram(message),
            0,
            TrafficCounters::default(),
        );
    }

    let mut registers = vec![None; program.register_count];
    let mut spills = vec![None; program.spill_slots];
    let mut traffic = TrafficCounters::default();
    for (name, location) in &program.inputs {
        let Some(value) = inputs.get(name) else {
            return result(ExecutionOutcome::MissingInput(name.clone()), 0, traffic);
        };
        match location {
            Location::Register(register) => {
                registers[*register] = Some(*value);
                traffic.register_writes += 1;
            }
            Location::Spill(slot) => {
                spills[*slot] = Some(*value);
                traffic.spill_stores += 1;
            }
        }
    }

    let mut pc = program.entry_pc;
    let mut fuel_used = 0;
    loop {
        let Some(operation) = program.code.get(pc) else {
            return result(
                ExecutionOutcome::InvalidProgram(format!("program counter {pc} is out of range")),
                fuel_used,
                traffic,
            );
        };
        if operation.consumes_fuel {
            if fuel_used >= fuel_limit {
                return result(ExecutionOutcome::FuelExhausted, fuel_used, traffic);
            }
            fuel_used += 1;
        }
        let next_pc = pc + 1;
        match &operation.kind {
            MachineKind::Nop => pc = next_pc,
            MachineKind::Const { dst, value } => {
                registers[*dst] = Some(*value);
                traffic.register_writes += 1;
                pc = next_pc;
            }
            MachineKind::Move { dst, src } => {
                let value =
                    match read_operand(&MachineOperand::Register(*src), &registers, &mut traffic) {
                        Ok(value) => value,
                        Err(outcome) => return result(outcome, fuel_used, traffic),
                    };
                registers[*dst] = Some(value);
                traffic.register_writes += 1;
                pc = next_pc;
            }
            MachineKind::Add { dst, left, right }
            | MachineKind::Sub { dst, left, right }
            | MachineKind::Mul { dst, left, right } => {
                let left_value = match read_operand(left, &registers, &mut traffic) {
                    Ok(value) => value,
                    Err(outcome) => return result(outcome, fuel_used, traffic),
                };
                let right_value = match read_operand(right, &registers, &mut traffic) {
                    Ok(value) => value,
                    Err(outcome) => return result(outcome, fuel_used, traffic),
                };
                let value = match &operation.kind {
                    MachineKind::Add { .. } => left_value.wrapping_add(right_value),
                    MachineKind::Sub { .. } => left_value.wrapping_sub(right_value),
                    MachineKind::Mul { .. } => left_value.wrapping_mul(right_value),
                    _ => unreachable!(),
                };
                registers[*dst] = Some(value);
                traffic.register_writes += 1;
                pc = next_pc;
            }
            MachineKind::Load { dst, slot } => {
                let Some(value) = spills[*slot] else {
                    return result(
                        ExecutionOutcome::UninitializedSpill(*slot),
                        fuel_used,
                        traffic,
                    );
                };
                traffic.spill_loads += 1;
                registers[*dst] = Some(value);
                traffic.register_writes += 1;
                pc = next_pc;
            }
            MachineKind::Store { slot, src } => {
                let value =
                    match read_operand(&MachineOperand::Register(*src), &registers, &mut traffic) {
                        Ok(value) => value,
                        Err(outcome) => return result(outcome, fuel_used, traffic),
                    };
                spills[*slot] = Some(value);
                traffic.spill_stores += 1;
                pc = next_pc;
            }
            MachineKind::Jump { target } => pc = *target,
            MachineKind::BranchNonZero {
                cond,
                then_target,
                else_target,
            } => {
                let condition = match read_operand(cond, &registers, &mut traffic) {
                    Ok(value) => value,
                    Err(outcome) => return result(outcome, fuel_used, traffic),
                };
                pc = if condition != 0 {
                    *then_target
                } else {
                    *else_target
                };
            }
            MachineKind::Return { src } => {
                return match read_operand(src, &registers, &mut traffic) {
                    Ok(value) => result(ExecutionOutcome::Returned(value), fuel_used, traffic),
                    Err(outcome) => result(outcome, fuel_used, traffic),
                };
            }
        }
    }
}

/// Validate every instruction, including unreachable code, before execution.
/// The dataflow pass also proves that every reachable spill load is preceded by
/// a store or an initialized input on every incoming path.
pub fn validate_bytecode(program: &LoweredProgram) -> Result<(), String> {
    if program.register_count < 2 {
        return Err("lowered program requires at least two physical registers".into());
    }
    if program.code.is_empty() || program.entry_pc >= program.code.len() {
        return Err("entry program counter is out of range".into());
    }
    let mut initialized_inputs = HashSet::new();
    for (name, location) in &program.inputs {
        match location {
            Location::Register(register) if *register < program.register_count => {}
            Location::Register(register) => {
                return Err(format!("input {name} uses invalid register {register}"))
            }
            Location::Spill(slot) if *slot < program.spill_slots => {
                initialized_inputs.insert(*slot);
            }
            Location::Spill(slot) => {
                return Err(format!("input {name} uses invalid spill slot {slot}"))
            }
        }
    }

    let code_len = program.code.len();
    let mut successors = vec![Vec::new(); code_len];
    for (pc, operation) in program.code.iter().enumerate() {
        validate_registers(operation, program.register_count)?;
        match &operation.kind {
            MachineKind::Load { slot, .. } => check_slot(*slot, program.spill_slots, "load")?,
            MachineKind::Store { slot, .. } => check_slot(*slot, program.spill_slots, "store")?,
            _ => {}
        }
        match &operation.kind {
            MachineKind::Jump { target } => {
                check_target(*target, code_len)?;
                successors[pc].push(*target);
            }
            MachineKind::BranchNonZero {
                then_target,
                else_target,
                ..
            } => {
                check_target(*then_target, code_len)?;
                check_target(*else_target, code_len)?;
                successors[pc].push(*then_target);
                if then_target != else_target {
                    successors[pc].push(*else_target);
                }
            }
            MachineKind::Return { .. } => {}
            _ if pc + 1 < code_len => successors[pc].push(pc + 1),
            _ => return Err(format!("instruction {pc} falls off the end of the program")),
        }
    }
    let mut reachable = vec![false; code_len];
    let mut queue = VecDeque::from([program.entry_pc]);
    while let Some(pc) = queue.pop_front() {
        if reachable[pc] {
            continue;
        }
        reachable[pc] = true;
        queue.extend(successors[pc].iter().copied());
    }
    let mut predecessors = vec![Vec::new(); code_len];
    for (pc, next_pcs) in successors.iter().enumerate() {
        if reachable[pc] {
            for next in next_pcs {
                if reachable[*next] {
                    predecessors[*next].push(pc);
                }
            }
        }
    }

    let mut incoming = vec![vec![true; program.spill_slots]; code_len];
    let mut outgoing = incoming.clone();
    for pc in 0..code_len {
        if !reachable[pc] {
            incoming[pc].fill(false);
            outgoing[pc].fill(false);
        } else {
            apply_spill_store(&program.code[pc], &mut outgoing[pc]);
        }
    }

    loop {
        let mut changed = false;
        for pc in 0..code_len {
            if !reachable[pc] {
                continue;
            }
            let next_in = if pc == program.entry_pc {
                let mut state = vec![false; program.spill_slots];
                for slot in &initialized_inputs {
                    state[*slot] = true;
                }
                // The external first-entry edge and all loop backedges meet at
                // the entry instruction, so a slot must be initialized on all.
                for predecessor in &predecessors[pc] {
                    for (slot, initialized) in state.iter_mut().enumerate() {
                        *initialized &= outgoing[*predecessor][slot];
                    }
                }
                state
            } else if predecessors[pc].is_empty() {
                vec![false; program.spill_slots]
            } else {
                let mut state = outgoing[predecessors[pc][0]].clone();
                for predecessor in &predecessors[pc][1..] {
                    for (slot, initialized) in state.iter_mut().enumerate() {
                        *initialized &= outgoing[*predecessor][slot];
                    }
                }
                state
            };
            let mut next_out = next_in.clone();
            apply_spill_store(&program.code[pc], &mut next_out);
            if next_in != incoming[pc] || next_out != outgoing[pc] {
                incoming[pc] = next_in;
                outgoing[pc] = next_out;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for pc in 0..code_len {
        if reachable[pc] {
            if let MachineKind::Load { slot, .. } = &program.code[pc].kind {
                if !incoming[pc][*slot] {
                    return Err(format!(
                        "spill slot {slot} may be read before initialization at instruction {pc}"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_registers(operation: &MachineOp, register_count: usize) -> Result<(), String> {
    let mut registers = Vec::new();
    match &operation.kind {
        MachineKind::Nop | MachineKind::Jump { .. } => {}
        MachineKind::Const { dst, .. } | MachineKind::Load { dst, .. } => registers.push(*dst),
        MachineKind::Move { dst, src } => {
            registers.push(*dst);
            registers.push(*src);
        }
        MachineKind::Add { dst, left, right }
        | MachineKind::Sub { dst, left, right }
        | MachineKind::Mul { dst, left, right } => {
            registers.push(*dst);
            add_operand_register(left, &mut registers);
            add_operand_register(right, &mut registers);
        }
        MachineKind::Store { slot, src } => {
            let _ = slot;
            registers.push(*src);
        }
        MachineKind::BranchNonZero { cond, .. } => add_operand_register(cond, &mut registers),
        MachineKind::Return { src } => add_operand_register(src, &mut registers),
    }
    for register in registers {
        if register >= register_count {
            return Err(format!("invalid physical register {register}"));
        }
    }
    Ok(())
}

fn add_operand_register(operand: &MachineOperand, registers: &mut Vec<usize>) {
    if let MachineOperand::Register(register) = operand {
        registers.push(*register);
    }
}

fn check_slot(slot: usize, spill_slots: usize, operation: &str) -> Result<(), String> {
    if slot >= spill_slots {
        Err(format!("{operation} references invalid spill slot {slot}"))
    } else {
        Ok(())
    }
}

fn check_target(target: usize, code_len: usize) -> Result<(), String> {
    if target >= code_len {
        Err(format!("branch target {target} is out of range"))
    } else {
        Ok(())
    }
}

fn apply_spill_store(operation: &MachineOp, state: &mut [bool]) {
    if let MachineKind::Store { slot, .. } = &operation.kind {
        state[*slot] = true;
    }
}

fn read_operand(
    operand: &MachineOperand,
    registers: &[Option<i32>],
    traffic: &mut TrafficCounters,
) -> Result<i32, ExecutionOutcome> {
    match operand {
        MachineOperand::Immediate(value) => Ok(*value),
        MachineOperand::Register(register) => {
            traffic.register_reads += 1;
            registers[*register].ok_or(ExecutionOutcome::UninitializedRegister(*register))
        }
    }
}

fn result(outcome: ExecutionOutcome, fuel_used: u64, traffic: TrafficCounters) -> ExecutionResult {
    ExecutionResult {
        outcome,
        fuel_used,
        traffic,
    }
}
