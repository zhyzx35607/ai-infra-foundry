use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    fmt,
};

pub const MAX_INSTRUCTIONS: usize = 16_384;
pub const MAX_STEPS: usize = 1_000_000;
pub const STACK_SIZE: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);
impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl Error for ParseError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    MovImm,
    MovReg,
    AddImm,
    AddReg,
    Load,
    Store,
    JumpEqImm,
    Jump,
    Call,
    Exit,
    Unsupported(u8),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Insn {
    pub op: Op,
    pub dst: u8,
    pub src: u8,
    pub off: i16,
    pub imm: i32,
    pub width: u8,
}

pub fn parse(bytes: &[u8]) -> Result<Vec<Insn>, ParseError> {
    if !bytes.len().is_multiple_of(8) {
        return Err(ParseError(
            "instruction stream length is not a multiple of 8".into(),
        ));
    }
    let count = bytes.len() / 8;
    if count > MAX_INSTRUCTIONS {
        return Err(ParseError(format!(
            "instruction count exceeds limit {MAX_INSTRUCTIONS}"
        )));
    }
    let mut result = Vec::with_capacity(count);
    let (chunks, _) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let code = chunk[0];
        let regs = chunk[1];
        let dst = regs & 0x0f;
        let src = regs >> 4;
        if dst > 10 || src > 10 {
            return Err(ParseError("register number exceeds r10".into()));
        }
        let off = i16::from_le_bytes([chunk[2], chunk[3]]);
        let imm = i32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let (op, width) = match code {
            0xb7 if regs >> 4 == 0 => (Op::MovImm, 0),
            0xbf if regs >> 4 == 0xf => (Op::MovReg, 0),
            0x07 if regs >> 4 == 0 => (Op::AddImm, 0),
            0x0f if regs >> 4 == 0xf => (Op::AddReg, 0),
            0x79 if regs >> 4 == 0 => (Op::Load, 8),
            0x61 if regs >> 4 == 0 => (Op::Load, 4),
            0x69 if regs >> 4 == 0 => (Op::Load, 2),
            0x71 if regs >> 4 == 0 => (Op::Load, 1),
            0x7b if regs >> 4 == 0 => (Op::Store, 8),
            0x63 if regs >> 4 == 0 => (Op::Store, 4),
            0x6b if regs >> 4 == 0 => (Op::Store, 2),
            0x73 if regs >> 4 == 0 => (Op::Store, 1),
            0x15 if regs >> 4 == 0 => (Op::JumpEqImm, 0),
            0x05 if regs >> 4 == 0 => (Op::Jump, 0),
            0x85 if regs >> 4 == 0 => (Op::Call, 0),
            0x95 if regs >> 4 == 0 => (Op::Exit, 0),
            other => (Op::Unsupported(other), 0),
        };
        if code == 0x18 {
            return Err(ParseError(
                "64-bit immediate loads require a second instruction and are unsupported".into(),
            ));
        }
        result.push(Insn {
            op,
            dst,
            src,
            off,
            imm,
            width,
        });
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reg {
    Uninit,
    Scalar { min: i64, max: i64 },
    StackPointer { min_offset: i32, max_offset: i32 },
    ContextPointer { min_offset: i32, max_offset: i32 },
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    regs: [Reg; 11],
    initialized: [bool; STACK_SIZE],
}
impl State {
    fn initial() -> Self {
        let mut regs = [Reg::Uninit; 11];
        regs[10] = Reg::StackPointer {
            min_offset: 0,
            max_offset: 0,
        };
        Self {
            regs,
            initialized: [false; STACK_SIZE],
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub offset: usize,
    pub code: String,
    pub severity: String,
    pub uncertainty: String,
    pub evidence: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub instruction_count: usize,
    pub diagnostics: Vec<Diagnostic>,
    pub steps: usize,
}

fn diagnostic(
    offset: usize,
    code: &str,
    severity: &str,
    uncertainty: &str,
    evidence: impl Into<String>,
) -> Diagnostic {
    Diagnostic {
        offset,
        code: code.into(),
        severity: severity.into(),
        uncertainty: uncertainty.into(),
        evidence: evidence.into(),
    }
}

pub fn analyze(program: &[Insn], step_limit: usize) -> Analysis {
    let mut diagnostics = Vec::new();
    if program.len() > MAX_INSTRUCTIONS {
        diagnostics.push(diagnostic(
            0,
            "instruction_limit",
            "warning",
            "analysis_limit",
            format!(
                "instruction count {} exceeds {}",
                program.len(),
                MAX_INSTRUCTIONS
            ),
        ));
        return Analysis {
            instruction_count: program.len(),
            diagnostics,
            steps: 0,
        };
    }
    if program.is_empty() {
        diagnostics.push(diagnostic(
            0,
            "empty_program",
            "error",
            "definite",
            "program contains no instructions",
        ));
        return Analysis {
            instruction_count: 0,
            diagnostics,
            steps: 0,
        };
    }
    let mut states: BTreeMap<usize, State> = BTreeMap::new();
    states.insert(0, State::initial());
    let mut queue = VecDeque::from([0usize]);
    let mut steps = 0usize;
    while let Some(pc) = queue.pop_front() {
        if steps >= step_limit {
            diagnostics.push(diagnostic(
                pc * 8,
                "step_budget_exhausted",
                "warning",
                "analysis_limit",
                format!("worklist step limit {step_limit} reached"),
            ));
            break;
        }
        steps += 1;
        if pc >= program.len() {
            diagnostics.push(diagnostic(
                pc * 8,
                "invalid_control_flow",
                "error",
                "definite",
                "control flow falls past the final instruction",
            ));
            continue;
        }
        let mut state = states[&pc].clone();
        let insn = program[pc];
        let mut successors = Vec::new();
        let mut terminal = false;
        match insn.op {
            Op::MovImm => {
                state.regs[insn.dst as usize] = Reg::Scalar {
                    min: insn.imm as i64,
                    max: insn.imm as i64,
                }
            }
            Op::MovReg => state.regs[insn.dst as usize] = state.regs[insn.src as usize],
            Op::AddImm => {
                state.regs[insn.dst as usize] = add_imm(state.regs[insn.dst as usize], insn.imm)
            }
            Op::AddReg => {
                state.regs[insn.dst as usize] =
                    add_reg(state.regs[insn.dst as usize], state.regs[insn.src as usize])
            }
            Op::Load | Op::Store => {
                let store = insn.op == Op::Store;
                let base_index = if store { insn.dst } else { insn.src } as usize;
                let width = if (1..=8).contains(&insn.width) {
                    insn.width as i32
                } else {
                    8
                };
                let base = state.regs[base_index];
                match base {
                    Reg::StackPointer { min_offset, max_offset } => {
                        let low = min_offset.saturating_add(insn.off as i32); let high = max_offset.saturating_add(insn.off as i32);
                        if low < -(STACK_SIZE as i32) || high + width > 0 {
                            diagnostics.push(diagnostic(pc*8,"out_of_bounds_stack_access","error","definite",format!("access range [{low}, {}) is outside stack [-{STACK_SIZE}, 0)", high + width)));
                        } else {
                            let first = (STACK_SIZE as i32 + low) as usize; let last = (STACK_SIZE as i32 + high + width) as usize;
                            if store { for byte in &mut state.initialized[first..last] { *byte = true; } }
                            else if state.initialized[first..last].iter().any(|byte| !byte) { diagnostics.push(diagnostic(pc*8,"uninitialized_stack_read","error","definite",format!("read bytes [{low}, {}) include uninitialized stack memory",high+width))); }
                        }
                    }
                    Reg::ContextPointer { min_offset, max_offset } => diagnostics.push(diagnostic(pc*8,"context_access","info","possible",format!("context access offset range [{}, {}] is not validated against runtime context size", min_offset + insn.off as i32, max_offset + insn.off as i32))),
                    _ => diagnostics.push(diagnostic(pc*8,"invalid_memory_base","error","definite",format!("r{base_index} is not a valid pointer (state {base:?})"))),
                }
                if !store {
                    state.regs[insn.dst as usize] = Reg::Unknown;
                }
            }
            Op::Jump => {
                add_jump(
                    pc,
                    insn.off,
                    program.len(),
                    &mut successors,
                    &mut diagnostics,
                );
                terminal = true;
            }
            Op::JumpEqImm => {
                add_jump(
                    pc,
                    insn.off,
                    program.len(),
                    &mut successors,
                    &mut diagnostics,
                );
                if pc + 1 < program.len() {
                    successors.push(pc + 1);
                } else {
                    diagnostics.push(diagnostic(
                        pc * 8,
                        "invalid_control_flow",
                        "error",
                        "definite",
                        "conditional fallthrough passes final instruction",
                    ));
                }
                terminal = true;
            }
            Op::Call => {
                state.regs[0] = Reg::Unknown;
                state.regs[1..=5].fill(Reg::Uninit);
            }
            Op::Exit => terminal = true,
            Op::Unsupported(code) => {
                diagnostics.push(diagnostic(
                    pc * 8,
                    "unsupported_instruction",
                    "warning",
                    "analysis_limit",
                    format!("opcode 0x{code:02x} is outside the modeled subset"),
                ));
                terminal = true;
            }
        }
        if !terminal && pc + 1 < program.len() {
            successors.push(pc + 1);
        } else if !terminal {
            diagnostics.push(diagnostic(
                pc * 8,
                "invalid_control_flow",
                "error",
                "definite",
                "execution falls past the final instruction without exit",
            ));
        }
        successors.sort_unstable();
        successors.dedup();
        for next in successors {
            if next >= program.len() {
                diagnostics.push(diagnostic(
                    pc * 8,
                    "invalid_jump_target",
                    "error",
                    "definite",
                    format!(
                        "target instruction {next} is outside program length {}",
                        program.len()
                    ),
                ));
                continue;
            }
            match states.get_mut(&next) {
                None => {
                    states.insert(next, state.clone());
                    queue.push_back(next);
                }
                Some(existing) => {
                    if join(existing, &state) {
                        queue.push_back(next);
                    }
                }
            }
        }
    }
    diagnostics
        .sort_by(|a, b| (a.offset, &a.code, &a.evidence).cmp(&(b.offset, &b.code, &b.evidence)));
    diagnostics.dedup();
    Analysis {
        instruction_count: program.len(),
        diagnostics,
        steps,
    }
}

fn add_jump(
    pc: usize,
    off: i16,
    len: usize,
    successors: &mut Vec<usize>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let target = pc as i64 + 1 + off as i64;
    if target < 0 || target as usize >= len {
        diagnostics.push(diagnostic(
            pc * 8,
            "invalid_jump_target",
            "error",
            "definite",
            format!("jump target {target} is outside instruction range 0..{len}"),
        ));
    } else {
        successors.push(target as usize);
    }
}
fn add_imm(reg: Reg, value: i32) -> Reg {
    match reg {
        Reg::Scalar { min, max } => Reg::Scalar {
            min: min.saturating_add(value as i64),
            max: max.saturating_add(value as i64),
        },
        Reg::StackPointer {
            min_offset,
            max_offset,
        } => Reg::StackPointer {
            min_offset: min_offset.saturating_add(value),
            max_offset: max_offset.saturating_add(value),
        },
        Reg::ContextPointer {
            min_offset,
            max_offset,
        } => Reg::ContextPointer {
            min_offset: min_offset.saturating_add(value),
            max_offset: max_offset.saturating_add(value),
        },
        _ => Reg::Unknown,
    }
}
fn add_reg(left: Reg, right: Reg) -> Reg {
    match (left, right) {
        (Reg::Scalar { min: a, max: b }, Reg::Scalar { min: c, max: d }) => Reg::Scalar {
            min: a.saturating_add(c),
            max: b.saturating_add(d),
        },
        (
            Reg::StackPointer {
                min_offset: a,
                max_offset: b,
            },
            Reg::Scalar { min: c, max: d },
        ) if c == d && i32::try_from(c).is_ok() => Reg::StackPointer {
            min_offset: a.saturating_add(c as i32),
            max_offset: b.saturating_add(d as i32),
        },
        _ => Reg::Unknown,
    }
}
fn join(left: &mut State, right: &State) -> bool {
    let old = left.clone();
    for i in 0..11 {
        left.regs[i] = match (left.regs[i], right.regs[i]) {
            (Reg::Scalar { min: a, max: b }, Reg::Scalar { min: c, max: d }) => Reg::Scalar {
                min: a.min(c),
                max: b.max(d),
            },
            (
                Reg::StackPointer {
                    min_offset: a,
                    max_offset: b,
                },
                Reg::StackPointer {
                    min_offset: c,
                    max_offset: d,
                },
            ) => Reg::StackPointer {
                min_offset: a.min(c),
                max_offset: b.max(d),
            },
            (
                Reg::ContextPointer {
                    min_offset: a,
                    max_offset: b,
                },
                Reg::ContextPointer {
                    min_offset: c,
                    max_offset: d,
                },
            ) => Reg::ContextPointer {
                min_offset: a.min(c),
                max_offset: b.max(d),
            },
            (a, b) if a == b => a,
            _ => Reg::Unknown,
        };
    }
    for i in 0..STACK_SIZE {
        left.initialized[i] &= right.initialized[i];
    }
    *left != old
}

#[cfg(test)]
mod tests {
    use super::*;
    fn i(op: Op, dst: u8, src: u8, off: i16, imm: i32) -> Insn {
        Insn {
            op,
            dst,
            src,
            off,
            imm,
            width: 8,
        }
    }
    #[test]
    fn safe_and_out_of_bounds_stack_accesses_are_distinguished() {
        let safe = [
            i(Op::Store, 10, 0, -8, 8),
            i(Op::Load, 0, 10, -8, 8),
            i(Op::Exit, 0, 0, 0, 0),
        ];
        assert!(analyze(&safe, 100).diagnostics.is_empty());
        let bad = [i(Op::Load, 0, 10, -520, 8), i(Op::Exit, 0, 0, 0, 0)];
        assert_eq!(
            analyze(&bad, 100).diagnostics[0].code,
            "out_of_bounds_stack_access"
        );
    }
    #[test]
    fn bad_jump_and_budget_exhaustion_are_explicit() {
        let bad = [i(Op::Jump, 0, 0, 10, 0)];
        assert_eq!(analyze(&bad, 10).diagnostics[0].code, "invalid_jump_target");
        let looped = [
            i(Op::MovImm, 0, 0, 0, 0),
            i(Op::AddImm, 0, 0, 0, 1),
            i(Op::Jump, 0, 0, -2, 0),
        ];
        assert_eq!(
            analyze(&looped, 2).diagnostics[0].uncertainty,
            "analysis_limit"
        );
    }
    #[test]
    fn parser_rejects_partial_slots_and_limits() {
        assert!(parse(&[0; 7]).is_err());
        assert_eq!(
            parse(&[0xb7, 0, 0, 0, 1, 0, 0, 0]).unwrap()[0].op,
            Op::MovImm
        );
    }
}
