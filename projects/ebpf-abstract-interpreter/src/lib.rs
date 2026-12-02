use serde::Serialize;
use std::collections::{BTreeSet, VecDeque};

pub const MAX_INSTRUCTIONS: usize = 65_536;
pub const STACK_SIZE: usize = 512;

#[derive(Clone, Debug, Serialize)]
pub struct Instruction {
    pub index: usize,
    pub offset: usize,
    pub opcode: u8,
    pub dst: u8,
    pub src: u8,
    pub offset_imm: i16,
    pub immediate: i32,
    pub size: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub code: String,
    pub message: String,
    pub instruction: Option<usize>,
    pub source_offset: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Analysis {
    pub instruction_count: usize,
    pub reachable: Vec<usize>,
    pub unreachable: Vec<usize>,
    pub findings: Vec<Finding>,
    pub steps: usize,
    pub exhausted: bool,
}

#[derive(Clone, Debug)]
pub struct DecodeError {
    pub offset: usize,
    pub message: String,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte offset {}", self.message, self.offset)
    }
}

impl std::error::Error for DecodeError {}

pub fn decode(bytes: &[u8]) -> Result<Vec<Instruction>, DecodeError> {
    if !bytes.len().is_multiple_of(8) {
        return Err(DecodeError {
            offset: bytes.len() - bytes.len() % 8,
            message: "truncated instruction".into(),
        });
    }
    let count = bytes.len() / 8;
    if count > MAX_INSTRUCTIONS {
        return Err(DecodeError {
            offset: 0,
            message: format!("instruction limit exceeded ({count} > {MAX_INSTRUCTIONS})"),
        });
    }
    let mut result = Vec::with_capacity(count);
    let mut index = 0;
    while index < count {
        let offset = index * 8;
        let b = &bytes[offset..offset + 8];
        let opcode = b[0];
        let dst = b[1] & 0x0f;
        let src = b[1] >> 4;
        if dst > 10 || src > 10 {
            return Err(DecodeError {
                offset,
                message: "register number out of range".into(),
            });
        }
        let offset_imm = i16::from_le_bytes([b[2], b[3]]);
        let immediate = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        let size = if opcode == 0x18 { 16 } else { 8 };
        if size == 16 {
            if index + 1 >= count {
                return Err(DecodeError {
                    offset,
                    message: "truncated wide immediate".into(),
                });
            }
            if bytes[offset + 8] != 0 {
                return Err(DecodeError {
                    offset: offset + 8,
                    message: "invalid wide immediate continuation".into(),
                });
            }
        }
        result.push(Instruction {
            index,
            offset,
            opcode,
            dst,
            src,
            offset_imm,
            immediate,
            size,
        });
        index += size / 8;
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegType {
    Uninitialized,
    Scalar,
    Context,
    Stack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    regs: [RegType; 11],
    stack: [bool; STACK_SIZE],
}

impl State {
    fn initial() -> Self {
        let mut regs = [RegType::Uninitialized; 11];
        regs[1] = RegType::Context;
        regs[10] = RegType::Stack;
        Self {
            regs,
            stack: [false; STACK_SIZE],
        }
    }

    fn join(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for i in 0..11 {
            let joined = if self.regs[i] == other.regs[i] {
                self.regs[i]
            } else {
                RegType::Uninitialized
            };
            if self.regs[i] != joined {
                self.regs[i] = joined;
                changed = true;
            }
        }
        for i in 0..STACK_SIZE {
            let initialized = self.stack[i] && other.stack[i];
            if self.stack[i] != initialized {
                self.stack[i] = initialized;
                changed = true;
            }
        }
        changed
    }
}

fn is_jump(op: u8) -> bool {
    op & 0x07 == 0x05 && op & 0xe0 == 0x00
}
fn is_conditional(op: u8) -> bool {
    is_jump(op) && op != 0x05 && op != 0x06
}

pub fn analyze(bytes: &[u8], max_steps: usize) -> Result<Analysis, DecodeError> {
    let instructions = decode(bytes)?;
    let mut by_index = vec![None; instructions.len()];
    for ins in &instructions {
        by_index[ins.index] = Some(ins);
    }
    let mut findings = Vec::new();
    let mut successors = vec![Vec::new(); instructions.len()];
    let mut leaders = BTreeSet::new();
    if !instructions.is_empty() {
        leaders.insert(0);
    }
    for ins in &instructions {
        let next = ins.index + ins.size / 8;
        if is_jump(ins.opcode) {
            if ins.opcode != 0x05 && ins.opcode != 0x06 {
                let target = (next as i64) + i64::from(ins.offset_imm);
                if target < 0
                    || target >= instructions.len() as i64
                    || by_index[target as usize].is_none()
                {
                    findings.push(Finding {
                        code: "invalid_jump_target".into(),
                        message: format!(
                            "jump target {} is outside an instruction boundary",
                            target
                        ),
                        instruction: Some(ins.index),
                        source_offset: Some(ins.offset),
                    });
                } else {
                    successors[ins.index].push(target as usize);
                    leaders.insert(target as usize);
                }
            }
            if is_conditional(ins.opcode) && next < instructions.len() {
                successors[ins.index].push(next);
                leaders.insert(next);
            }
        } else if next < instructions.len() {
            successors[ins.index].push(next);
        }
    }
    let mut states: Vec<Option<State>> = vec![None; instructions.len()];
    let mut queue = VecDeque::new();
    if !instructions.is_empty() {
        states[0] = Some(State::initial());
        queue.push_back(0);
    }
    let mut steps = 0usize;
    let mut exhausted = false;
    while let Some(index) = queue.pop_front() {
        if steps >= max_steps {
            exhausted = true;
            break;
        }
        steps += 1;
        let ins = by_index[index].expect("decoded instruction index");
        let mut state = states[index].as_ref().expect("queued state").clone();
        let cls = ins.opcode & 0x07;
        if ins.opcode == 0x95 || ins.opcode == 0x05 || ins.opcode == 0x06 {
            continue;
        }
        if cls == 0x07 || cls == 0x04 {
            // ALU64 / ALU32
            let operation = ins.opcode & 0xf0;
            if operation == 0xb0 || operation == 0x00 || operation == 0x80 {
                if (operation != 0xb0 && state.regs[ins.dst as usize] == RegType::Uninitialized)
                    || (operation == 0xb0
                        && ins.opcode & 0x08 != 0
                        && state.regs[ins.src as usize] == RegType::Uninitialized)
                {
                    findings.push(Finding {
                        code: "uninitialized_register_read".into(),
                        message: "operation reads an uninitialized register".into(),
                        instruction: Some(index),
                        source_offset: Some(ins.offset),
                    });
                }
                if operation == 0xb0 {
                    state.regs[ins.dst as usize] = if ins.opcode & 0x08 == 0 {
                        RegType::Scalar
                    } else {
                        state.regs[ins.src as usize]
                    };
                } else {
                    state.regs[ins.dst as usize] = RegType::Scalar;
                }
            }
        } else if cls == 0x01 {
            // memory load
            let base = state.regs[ins.src as usize];
            if base == RegType::Uninitialized {
                findings.push(Finding {
                    code: "uninitialized_register_read".into(),
                    message: format!("memory access uses uninitialized r{}", ins.src),
                    instruction: Some(index),
                    source_offset: Some(ins.offset),
                });
            }
            if base == RegType::Stack {
                let width: i64 = match ins.opcode & 0x18 {
                    0x00 => 4,
                    0x08 => 2,
                    0x10 => 1,
                    _ => 8,
                };
                let start = STACK_SIZE as i64 + i64::from(ins.offset_imm);
                let end = (start + width).clamp(0, STACK_SIZE as i64) as usize;
                if start < 0
                    || start + width > STACK_SIZE as i64
                    || (start.max(0) as usize..end).any(|i| !state.stack[i])
                {
                    findings.push(Finding {
                        code: "uninitialized_stack_read".into(),
                        message: "read from stack bytes that are not definitely initialized".into(),
                        instruction: Some(index),
                        source_offset: Some(ins.offset),
                    });
                }
            }
            state.regs[ins.dst as usize] = RegType::Scalar;
        } else if cls == 0x02 || cls == 0x03 {
            // memory store
            if cls == 0x03 && state.regs[ins.src as usize] == RegType::Uninitialized {
                findings.push(Finding {
                    code: "uninitialized_register_read".into(),
                    message: format!("store reads uninitialized r{}", ins.src),
                    instruction: Some(index),
                    source_offset: Some(ins.offset),
                });
            }
            if state.regs[ins.dst as usize] == RegType::Stack {
                let width: i64 = match ins.opcode & 0x18 {
                    0x00 => 4,
                    0x08 => 2,
                    0x10 => 1,
                    _ => 8,
                };
                let start = STACK_SIZE as i64 + i64::from(ins.offset_imm);
                if start < 0 || start + width > STACK_SIZE as i64 {
                    findings.push(Finding {
                        code: "stack_out_of_bounds".into(),
                        message: "stack write is outside the 512-byte frame".into(),
                        instruction: Some(index),
                        source_offset: Some(ins.offset),
                    });
                } else {
                    for byte in state
                        .stack
                        .iter_mut()
                        .skip(start as usize)
                        .take(width as usize)
                    {
                        *byte = true;
                    }
                }
            }
        }
        states[index] = Some(state.clone());
        for &target in &successors[index] {
            let changed = if let Some(existing) = states[target].as_mut() {
                existing.join(&state)
            } else {
                states[target] = Some(state.clone());
                true
            };
            if changed {
                queue.push_back(target);
            }
        }
    }
    if exhausted {
        findings.push(Finding {
            code: "analysis_limit_exceeded".into(),
            message: format!("analysis step limit {max_steps} reached"),
            instruction: queue.front().copied(),
            source_offset: queue
                .front()
                .and_then(|i| by_index[*i].map(|ins| ins.offset)),
        });
    }
    let reachable: Vec<usize> = states
        .iter()
        .enumerate()
        .filter_map(|(i, state)| state.as_ref().map(|_| i))
        .collect();
    let reachable_set: BTreeSet<usize> = reachable.iter().copied().collect();
    let unreachable = instructions
        .iter()
        .filter(|i| !reachable_set.contains(&i.index))
        .map(|i| i.index)
        .collect();
    findings.sort_by(|a, b| {
        (a.instruction, &a.code, a.source_offset).cmp(&(b.instruction, &b.code, b.source_offset))
    });
    findings.dedup_by(|a, b| {
        a.instruction == b.instruction && a.code == b.code && a.message == b.message
    });
    Ok(Analysis {
        instruction_count: instructions.len(),
        reachable,
        unreachable,
        findings,
        steps,
        exhausted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ins(op: u8, regs: u8, off: i16, imm: i32) -> [u8; 8] {
        let mut b = [0; 8];
        b[0] = op;
        b[1] = regs;
        b[2..4].copy_from_slice(&off.to_le_bytes());
        b[4..8].copy_from_slice(&imm.to_le_bytes());
        b
    }
    #[test]
    fn detects_invalid_jump_and_uninitialized_stack_read() {
        let mut code = Vec::new();
        code.extend(ins(0x15, 0, 100, 0));
        code.extend(ins(0x79, 0xa0, -8, 0));
        let result = analyze(&code, 100).unwrap();
        assert!(result
            .findings
            .iter()
            .any(|f| f.code == "invalid_jump_target"));
        assert!(result
            .findings
            .iter()
            .any(|f| f.code == "uninitialized_stack_read"));
    }
    #[test]
    fn reports_budget_exhaustion_deterministically() {
        let mut code = Vec::new();
        code.extend(ins(0xb7, 0, 0, 1));
        code.extend(ins(0x95, 0, 0, 0));
        let result = analyze(&code, 0).unwrap();
        assert!(result.exhausted);
        assert_eq!(result.findings[0].code, "analysis_limit_exceeded");
    }
    #[test]
    fn decoder_rejects_partial_input_with_offset() {
        let error = decode(&[0; 9]).unwrap_err();
        assert_eq!(error.offset, 8);
    }
}
