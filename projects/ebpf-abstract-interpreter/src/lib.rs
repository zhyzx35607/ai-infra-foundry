//! Bounded abstract interpreter for a documented subset of classic eBPF.
//!
//! Decoding accepts the standard 8-byte little-endian instruction layout and
//! 16-byte `lddw`. Unsupported instructions are reported as limitations.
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
    pub proven_safe: Vec<usize>,
    pub violations: Vec<Finding>,
    pub limitations: Vec<Finding>,
    /// Compatibility field containing both violations and limitations.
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
            offset: bytes.len() / 8 * 8,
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
    let mut decoded = Vec::with_capacity(count);
    let mut index = 0;
    while index < count {
        let offset = index * 8;
        let bytes8 = &bytes[offset..offset + 8];
        let opcode = bytes8[0];
        let dst = bytes8[1] & 0x0f;
        let src = bytes8[1] >> 4;
        if dst > 10 || src > 10 {
            return Err(DecodeError {
                offset,
                message: "register number out of range".into(),
            });
        }
        let size = if opcode == 0x18 { 16 } else { 8 };
        if size == 16 {
            if index + 1 >= count {
                return Err(DecodeError {
                    offset,
                    message: "truncated wide immediate".into(),
                });
            }
            let continuation = &bytes[offset + 8..offset + 16];
            if continuation[0] != 0
                || continuation[1] != 0
                || continuation[2] != 0
                || continuation[3] != 0
            {
                return Err(DecodeError {
                    offset: offset + 8,
                    message: "invalid wide immediate continuation".into(),
                });
            }
        }
        decoded.push(Instruction {
            index,
            offset,
            opcode,
            dst,
            src,
            offset_imm: i16::from_le_bytes([bytes8[2], bytes8[3]]),
            immediate: i32::from_le_bytes([bytes8[4], bytes8[5], bytes8[6], bytes8[7]]),
            size,
        });
        index += size / 8;
    }
    Ok(decoded)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reg {
    Uninit,
    Scalar { min: i64, max: i64 },
    Context,
    Stack { min: i64, max: i64 },
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    regs: [Reg; 11],
    stack: [bool; STACK_SIZE],
}
impl State {
    fn initial() -> Self {
        let mut regs = [Reg::Uninit; 11];
        regs[1] = Reg::Context;
        regs[10] = Reg::Stack { min: 0, max: 0 };
        Self {
            regs,
            stack: [false; STACK_SIZE],
        }
    }
    fn join(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for i in 0..11 {
            let a = self.regs[i];
            let b = other.regs[i];
            let joined = match (a, b) {
                (Reg::Scalar { min: a, max: b }, Reg::Scalar { min: c, max: d }) => Reg::Scalar {
                    min: a.min(c),
                    max: b.max(d),
                },
                (Reg::Stack { min: a, max: b }, Reg::Stack { min: c, max: d }) => Reg::Stack {
                    min: a.min(c),
                    max: b.max(d),
                },
                (Reg::Context, Reg::Context) => Reg::Context,
                (Reg::Uninit, Reg::Uninit) => Reg::Uninit,
                _ => Reg::Uninit,
            };
            if a != joined {
                self.regs[i] = joined;
                changed = true;
            }
        }
        for i in 0..STACK_SIZE {
            let initialized = self.stack[i] && other.stack[i];
            if initialized != self.stack[i] {
                self.stack[i] = initialized;
                changed = true;
            }
        }
        changed
    }
}

fn jump_class(op: u8) -> bool {
    op & 7 == 5 && op & 0xe0 == 0
}
fn is_conditional(op: u8) -> bool {
    jump_class(op) && op != 0x05 && op != 0x06
}
fn width(op: u8) -> usize {
    match op & 0x18 {
        0x00 => 4,
        0x08 => 2,
        0x10 => 1,
        _ => 8,
    }
}
fn finding(code: &str, message: String, index: usize, ins: &Instruction) -> Finding {
    Finding {
        code: code.into(),
        message,
        instruction: Some(index),
        source_offset: Some(ins.offset),
    }
}

pub fn analyze(bytes: &[u8], max_steps: usize) -> Result<Analysis, DecodeError> {
    let instructions = decode(bytes)?;
    let mut by_index = vec![None; instructions.len()];
    for ins in &instructions {
        by_index[ins.index] = Some(ins);
    }
    let mut limitations = Vec::new();
    let mut successors = vec![Vec::new(); instructions.len()];
    let mut leaders = BTreeSet::new();
    if !instructions.is_empty() {
        leaders.insert(0);
    }
    for ins in &instructions {
        let next = ins.index + ins.size / 8;
        if jump_class(ins.opcode) {
            if ins.opcode != 0x05 && ins.opcode != 0x06 {
                let target = next as i64 + i64::from(ins.offset_imm);
                if target < 0
                    || target >= instructions.len() as i64
                    || by_index[target as usize].is_none()
                {
                    limitations.push(finding(
                        "invalid_jump_target",
                        format!("jump target {target} is outside an instruction boundary"),
                        ins.index,
                        ins,
                    ));
                    if is_conditional(ins.opcode) && next < instructions.len() {
                        successors[ins.index].push(next);
                    }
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
    let mut proven_safe = BTreeSet::new();
    let mut violations = Vec::new();
    let mut steps = 0usize;
    let mut exhausted = false;
    while let Some(index) = queue.pop_front() {
        if steps >= max_steps {
            exhausted = true;
            queue.push_front(index);
            break;
        }
        steps += 1;
        let ins = by_index[index].expect("decoded instruction index");
        let mut state = states[index].as_ref().expect("queued state").clone();
        let cls = ins.opcode & 7;
        let op = ins.opcode & 0xf0;
        let mut understood = true;
        match ins.opcode {
            0x95 => continue,
            0x05 | 0x06 => continue,
            0x07 | 0x04 if ins.dst == 10 && matches!(op, 0x00 | 0x10) => {
                let dst = ins.dst as usize;
                let value = if ins.opcode & 8 == 0 {
                    i64::from(ins.immediate)
                } else {
                    0
                };
                match state.regs[dst] {
                    Reg::Stack { min, max } if ins.opcode & 0xf0 == 0x00 => {
                        state.regs[dst] = Reg::Stack {
                            min: min.saturating_add(value),
                            max: max.saturating_add(value),
                        };
                    }
                    Reg::Stack { min, max } if ins.opcode & 0xf0 == 0x10 => {
                        state.regs[dst] = Reg::Stack {
                            min: min.saturating_sub(value),
                            max: max.saturating_sub(value),
                        };
                    }
                    _ => {
                        state.regs[dst] = Reg::Scalar {
                            min: value,
                            max: value,
                        }
                    }
                }
            }
            0x07 | 0x04 => understood = false,
            0x18 => {
                state.regs[ins.dst as usize] = Reg::Scalar {
                    min: i64::from(ins.immediate),
                    max: i64::from(ins.immediate),
                };
            }
            _ if (cls == 7 || cls == 4) && matches!(op, 0x00 | 0x10 | 0x50 | 0xb0) => {
                let dst = ins.dst as usize;
                let source = if ins.opcode & 8 != 0 {
                    state.regs[ins.src as usize]
                } else {
                    Reg::Scalar {
                        min: i64::from(ins.immediate),
                        max: i64::from(ins.immediate),
                    }
                };
                if op == 0xb0 {
                    if ins.opcode & 8 != 0 {
                        state.regs[dst] = source;
                    } else {
                        state.regs[dst] = Reg::Scalar {
                            min: i64::from(ins.immediate),
                            max: i64::from(ins.immediate),
                        };
                    }
                } else if op == 0x00 || op == 0x10 || op == 0x50 {
                    if let (Reg::Scalar { min: a, max: b }, Reg::Scalar { min: c, max: d }) =
                        (state.regs[dst], source)
                    {
                        let (lo, hi) = match op {
                            0x00 => (a.saturating_add(c), b.saturating_add(d)),
                            0x10 => (a.saturating_sub(d), b.saturating_sub(c)),
                            _ => (a.min(c), b.max(d)),
                        };
                        state.regs[dst] = Reg::Scalar { min: lo, max: hi };
                    } else {
                        state.regs[dst] = Reg::Uninit;
                    }
                } else {
                    understood = false;
                }
            }
            _ if cls == 7 || cls == 4 => understood = false,
            _ if cls == 1 && ins.opcode & 0xe0 == 0x60 => {
                let base = state.regs[ins.src as usize];
                let access_width = width(ins.opcode) as i64;
                let mut safe_access = false;
                match base {
                    Reg::Uninit => violations.push(finding(
                        "uninitialized_register_read",
                        format!("memory access uses uninitialized r{}", ins.src),
                        index,
                        ins,
                    )),
                    Reg::Stack { min, max } => {
                        let start_min = STACK_SIZE as i64 + min + i64::from(ins.offset_imm);
                        let start_max = STACK_SIZE as i64 + max + i64::from(ins.offset_imm);
                        if start_min < 0 || start_max + access_width > STACK_SIZE as i64 {
                            violations.push(finding(
                                "stack_out_of_bounds",
                                "stack read is outside the 512-byte frame".into(),
                                index,
                                ins,
                            ));
                        } else if start_min != start_max {
                            limitations.push(finding(
                                "unresolved_pointer_bounds",
                                "stack pointer range prevents proving the access bounds".into(),
                                index,
                                ins,
                            ));
                        } else if (start_min as usize..(start_min + access_width) as usize)
                            .any(|byte| !state.stack[byte])
                        {
                            violations.push(finding(
                                "uninitialized_stack_read",
                                "read from stack bytes that are not definitely initialized".into(),
                                index,
                                ins,
                            ));
                        } else {
                            safe_access = true;
                        }
                    }
                    Reg::Context => limitations.push(finding(
                        "unresolved_pointer_bounds",
                        "context memory bounds are not modeled".into(),
                        index,
                        ins,
                    )),
                    Reg::Scalar { .. } => violations.push(finding(
                        "invalid_memory_base",
                        "memory access base is a scalar, not a pointer".into(),
                        index,
                        ins,
                    )),
                }
                if safe_access {
                    proven_safe.insert(index);
                }
                state.regs[ins.dst as usize] = Reg::Scalar {
                    min: i64::MIN,
                    max: i64::MAX,
                };
            }
            _ if cls == 2 || (cls == 3 && ins.opcode & 0xe0 == 0x60) => {
                let mut safe_access = false;
                if cls == 3 && matches!(state.regs[ins.src as usize], Reg::Uninit) {
                    violations.push(finding(
                        "uninitialized_register_read",
                        format!("store reads uninitialized r{}", ins.src),
                        index,
                        ins,
                    ));
                }
                match state.regs[ins.dst as usize] {
                    Reg::Stack { min, max } => {
                        let w = width(ins.opcode) as i64;
                        let low = STACK_SIZE as i64 + min + i64::from(ins.offset_imm);
                        let high = STACK_SIZE as i64 + max + i64::from(ins.offset_imm);
                        if low < 0 || high + w > STACK_SIZE as i64 {
                            violations.push(finding(
                                "stack_out_of_bounds",
                                "stack write is outside the 512-byte frame".into(),
                                index,
                                ins,
                            ));
                        } else if low != high {
                            limitations.push(finding(
                                "unresolved_pointer_bounds",
                                "stack pointer range prevents proving the write bounds".into(),
                                index,
                                ins,
                            ));
                        } else {
                            for byte in state.stack.iter_mut().skip(low as usize).take(w as usize) {
                                *byte = true;
                            }
                            safe_access = true;
                        }
                    }
                    Reg::Uninit => violations.push(finding(
                        "uninitialized_register_read",
                        format!("memory store uses uninitialized r{}", ins.dst),
                        index,
                        ins,
                    )),
                    Reg::Scalar { .. } => violations.push(finding(
                        "invalid_memory_base",
                        "memory store base is a scalar, not a pointer".into(),
                        index,
                        ins,
                    )),
                    Reg::Context => limitations.push(finding(
                        "unresolved_pointer_bounds",
                        "context memory bounds are not modeled".into(),
                        index,
                        ins,
                    )),
                }
                if safe_access {
                    proven_safe.insert(index);
                }
            }
            _ if cls == 1 || cls == 2 || cls == 3 => understood = false,
            _ => understood = false,
        }
        if !understood {
            limitations.push(finding(
                "unsupported_instruction",
                format!("opcode 0x{:02x} is outside the analyzed subset", ins.opcode),
                index,
                ins,
            ));
        }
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
        limitations.push(Finding {
            code: "analysis_limit_exceeded".into(),
            message: format!("analysis step limit {max_steps} reached"),
            instruction: queue.front().copied(),
            source_offset: queue
                .front()
                .and_then(|i| by_index[*i].map(|item| item.offset)),
        });
    }
    let reachable: Vec<usize> = states
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.as_ref().map(|_| i))
        .collect();
    let reachable_set: BTreeSet<usize> = reachable.iter().copied().collect();
    let unreachable = instructions
        .iter()
        .filter(|i| !reachable_set.contains(&i.index))
        .map(|i| i.index)
        .collect();
    let mut findings = violations.clone();
    findings.extend(limitations.clone());
    let sort = |items: &mut Vec<Finding>| {
        items.sort_by(|a, b| {
            (a.instruction, &a.code, a.source_offset).cmp(&(
                b.instruction,
                &b.code,
                b.source_offset,
            ))
        });
        items.dedup_by(|a, b| {
            a.instruction == b.instruction && a.code == b.code && a.message == b.message
        });
    };
    sort(&mut violations);
    sort(&mut limitations);
    sort(&mut findings);
    Ok(Analysis {
        instruction_count: instructions.len(),
        reachable,
        unreachable,
        proven_safe: proven_safe.into_iter().collect(),
        violations,
        limitations,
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
    fn reports_safe_stack_access_and_bad_accesses() {
        let mut safe = Vec::new();
        safe.extend(ins(0x7a, 0x0a, -8, 7));
        safe.extend(ins(0x79, 0xa0, -8, 0));
        safe.extend(ins(0x95, 0, 0, 0));
        let report = analyze(&safe, 100).unwrap();
        assert!(report.proven_safe.contains(&1));
        assert!(report.violations.is_empty());
        let mut bad = Vec::new();
        bad.extend(ins(0x7a, 0x0a, -513, 0));
        bad.extend(ins(0x95, 0, 0, 0));
        assert!(analyze(&bad, 100)
            .unwrap()
            .violations
            .iter()
            .any(|f| f.code == "stack_out_of_bounds"));
        let mut uninit = Vec::new();
        uninit.extend(ins(0x79, 0xa0, -8, 0));
        uninit.extend(ins(0x95, 0, 0, 0));
        assert!(analyze(&uninit, 100)
            .unwrap()
            .violations
            .iter()
            .any(|f| f.code == "uninitialized_stack_read"));
    }
    #[test]
    fn validates_targets_and_terminates_loops_with_budget() {
        let mut invalid = Vec::new();
        invalid.extend(ins(0x15, 0, 100, 0));
        invalid.extend(ins(0x95, 0, 0, 0));
        assert!(analyze(&invalid, 100)
            .unwrap()
            .limitations
            .iter()
            .any(|f| f.code == "invalid_jump_target"));
        let mut loop_code = Vec::new();
        loop_code.extend(ins(0x05, 0, -1, 0));
        let result = analyze(&loop_code, 3).unwrap();
        assert!(result.steps <= 3);
        assert!(!result.exhausted);
    }
    #[test]
    fn decoder_reports_malformed_inputs_precisely() {
        assert_eq!(decode(&[0; 9]).unwrap_err().offset, 8);
        let mut wide = Vec::new();
        wide.extend(ins(0x18, 0, 0, 1));
        assert_eq!(decode(&wide).unwrap_err().offset, 0);
    }
}
