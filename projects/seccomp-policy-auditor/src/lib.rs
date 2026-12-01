use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const MAX_INSNS: usize = 4096;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct RawInsn {
    pub code: u16,
    #[serde(default)]
    pub jt: u8,
    #[serde(default)]
    pub jf: u8,
    #[serde(default)]
    pub k: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    LoadWordAbs,
    LoadWordMem,
    LoadImmediate,
    And,
    Or,
    Xor,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Lsh,
    Rsh,
    Neg,
    JumpAlways,
    JumpEqual,
    JumpGreater,
    JumpGreaterEqual,
    JumpSet,
    ReturnK,
    ReturnA,
    StoreMem,
    Tax,
    Txa,
}

#[derive(Clone, Debug)]
pub struct Instruction {
    pub op: Op,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub pc: usize,
    pub message: String,
}

pub fn parse(raw: &[RawInsn]) -> Result<Vec<Instruction>, Diagnostic> {
    if raw.is_empty() {
        return Err(Diagnostic {
            pc: 0,
            message: "program is empty".into(),
        });
    }
    if raw.len() > MAX_INSNS {
        return Err(Diagnostic {
            pc: MAX_INSNS,
            message: "program exceeds instruction limit".into(),
        });
    }
    raw.iter()
        .enumerate()
        .map(|(pc, i)| {
            let op = match i.code {
                0x20 => Op::LoadWordAbs,
                0x60 => Op::LoadWordMem,
                0x00 => Op::LoadImmediate,
                0x54 => Op::And,
                0x44 => Op::Or,
                0xa4 => Op::Xor,
                0x04 => Op::Add,
                0x14 => Op::Sub,
                0x24 => Op::Mul,
                0x34 => Op::Div,
                0x94 => Op::Mod,
                0x64 => Op::Lsh,
                0x74 => Op::Rsh,
                0x84 => Op::Neg,
                0x05 => Op::JumpAlways,
                0x15 => Op::JumpEqual,
                0x25 => Op::JumpGreater,
                0x35 => Op::JumpGreaterEqual,
                0x45 => Op::JumpSet,
                0x06 => Op::ReturnK,
                0x16 => Op::ReturnA,
                0x02 => Op::StoreMem,
                0x07 => Op::Tax,
                0x87 => Op::Txa,
                _ => {
                    return Err(Diagnostic {
                        pc,
                        message: format!("unsupported or invalid opcode {:#06x}", i.code),
                    })
                }
            };
            let valid_encoding = match op {
                Op::LoadWordAbs => i.code == 0x20,
                Op::LoadWordMem => i.code == 0x60,
                Op::LoadImmediate => i.code == 0x00,
                Op::And
                | Op::Or
                | Op::Xor
                | Op::Add
                | Op::Sub
                | Op::Mul
                | Op::Div
                | Op::Mod
                | Op::Lsh
                | Op::Rsh => i.code & 0x08 == 0,
                Op::Neg => i.code == 0x84,
                Op::JumpAlways => i.code == 0x05,
                Op::JumpEqual | Op::JumpGreater | Op::JumpGreaterEqual | Op::JumpSet => {
                    i.code & 0x08 == 0
                }
                Op::ReturnK => i.code == 0x06,
                Op::ReturnA => i.code == 0x16,
                Op::StoreMem => i.code == 0x02,
                Op::Tax => i.code == 0x07,
                Op::Txa => i.code == 0x87,
            };
            if !valid_encoding {
                return Err(Diagnostic {
                    pc,
                    message: format!("invalid encoding for opcode {:#06x}", i.code),
                });
            }
            if matches!(op, Op::LoadWordMem | Op::StoreMem) && i.k >= 16 {
                return Err(Diagnostic {
                    pc,
                    message: "scratch-memory index must be below 16".into(),
                });
            }
            if matches!(op, Op::Div | Op::Mod) && i.k == 0 {
                return Err(Diagnostic {
                    pc,
                    message: "constant division by zero".into(),
                });
            }
            Ok(Instruction {
                op,
                jt: i.jt,
                jf: i.jf,
                k: i.k,
            })
        })
        .collect()
}

fn successors(code: &[Instruction], pc: usize) -> Result<Vec<usize>, Diagnostic> {
    let i = &code[pc];
    let target = |offset: u8| -> Result<usize, Diagnostic> {
        let to = pc + 1 + offset as usize;
        if to >= code.len() {
            return Err(Diagnostic {
                pc,
                message: format!("jump target {to} is outside program"),
            });
        }
        Ok(to)
    };
    match i.op {
        Op::ReturnK | Op::ReturnA => Ok(vec![]),
        Op::JumpAlways => {
            let to = pc
                .checked_add(1)
                .and_then(|x| x.checked_add(i.k as usize))
                .filter(|x| *x < code.len())
                .ok_or_else(|| Diagnostic {
                    pc,
                    message: "unconditional jump target is outside program".into(),
                })?;
            Ok(vec![to])
        }
        Op::JumpEqual | Op::JumpGreater | Op::JumpGreaterEqual | Op::JumpSet => {
            Ok(vec![target(i.jt)?, target(i.jf)?])
        }
        _ if pc + 1 < code.len() => Ok(vec![pc + 1]),
        _ => Err(Diagnostic {
            pc,
            message: "reachable path falls off end without return".into(),
        }),
    }
}

pub fn analyze(code: &[Instruction]) -> Result<Vec<usize>, Diagnostic> {
    let mut seen = vec![false; code.len()];
    let mut queue = VecDeque::from([0]);
    while let Some(pc) = queue.pop_front() {
        if seen[pc] {
            continue;
        }
        seen[pc] = true;
        for next in successors(code, pc)? {
            if !seen[next] {
                queue.push_back(next);
            }
        }
    }
    if !code
        .iter()
        .enumerate()
        .any(|(pc, i)| seen[pc] && matches!(i.op, Op::ReturnK | Op::ReturnA))
    {
        return Err(Diagnostic {
            pc: 0,
            message: "no reachable terminating return".into(),
        });
    }
    // A reachable cycle means some execution can run forever, even when another
    // branch reaches a return. Detect it with an iterative three-color DFS.
    let mut color = vec![0u8; code.len()];
    for start in 0..code.len() {
        if !seen[start] || color[start] != 0 {
            continue;
        }
        let mut stack = vec![(start, false)];
        while let Some((pc, exiting)) = stack.pop() {
            if exiting {
                color[pc] = 2;
                continue;
            }
            if color[pc] == 1 {
                return Err(Diagnostic {
                    pc,
                    message: "reachable non-terminating control-flow cycle".into(),
                });
            }
            if color[pc] == 2 {
                continue;
            }
            color[pc] = 1;
            stack.push((pc, true));
            for next in successors(code, pc)?.into_iter().rev() {
                if color[next] == 1 {
                    return Err(Diagnostic {
                        pc: next,
                        message: "reachable non-terminating control-flow cycle".into(),
                    });
                }
                if color[next] == 0 {
                    stack.push((next, false));
                }
            }
        }
    }
    Ok(seen
        .iter()
        .enumerate()
        .filter_map(|(pc, is_seen)| (!is_seen).then_some(pc))
        .collect())
}

pub const SECCOMP_RET_KILL_PROCESS: u32 = 0x80000000;
pub const SECCOMP_RET_KILL_THREAD: u32 = 0x00000000;
pub const SECCOMP_RET_TRAP: u32 = 0x00030000;
pub const SECCOMP_RET_ERRNO: u32 = 0x00050000;
pub const SECCOMP_RET_ALLOW: u32 = 0x7fff0000;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EvaluationInput {
    pub arch: u32,
    pub syscall: u32,
    #[serde(default)]
    pub args: [u64; 6],
}

#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub action: String,
    pub data: u16,
    pub pc: usize,
    pub raw: u32,
}

pub fn decode_action(raw: u32) -> Decision {
    let class = raw & 0xffff0000;
    let action = match class {
        0x80000000 => "kill_process",
        0x00000000 => "kill_thread",
        0x00030000 => "trap",
        0x00050000 => "errno",
        0x7fff0000 => "allow",
        0x00060000 => "user_notification",
        0x00070000 => "trace",
        0x7fc00000 => "log",
        0x7ff00000 => "allow",
        _ => "unknown",
    };
    Decision {
        action: action.into(),
        data: (raw & 0xffff) as u16,
        pc: 0,
        raw,
    }
}

pub fn evaluate(code: &[Instruction], input: &EvaluationInput) -> Result<Decision, Diagnostic> {
    let mut a = 0u32;
    let mut x = 0u32;
    let mut mem = [0u32; 16];
    let mut pc = 0usize;
    for _ in 0..=code.len() {
        let i = code.get(pc).ok_or_else(|| Diagnostic {
            pc,
            message: "program counter out of range".into(),
        })?;
        let next = pc + 1;
        let cond = match i.op {
            Op::LoadWordAbs => {
                a = match i.k {
                    0 => input.syscall,
                    4 => input.arch,
                    n @ 16..=60 if (n - 16) % 4 == 0 => input.args[((n - 16) / 4) as usize] as u32,
                    _ => {
                        return Err(Diagnostic {
                            pc,
                            message: format!("unsupported seccomp_data offset {}", i.k),
                        })
                    }
                };
                None
            }
            Op::LoadWordMem => {
                a = mem[i.k as usize];
                None
            }
            Op::LoadImmediate => {
                a = i.k;
                None
            }
            Op::StoreMem => {
                mem[i.k as usize] = a;
                None
            }
            Op::Tax => {
                x = a;
                None
            }
            Op::Txa => {
                a = x;
                None
            }
            Op::And => {
                a &= i.k;
                None
            }
            Op::Or => {
                a |= i.k;
                None
            }
            Op::Xor => {
                a ^= i.k;
                None
            }
            Op::Add => {
                a = a.wrapping_add(i.k);
                None
            }
            Op::Sub => {
                a = a.wrapping_sub(i.k);
                None
            }
            Op::Mul => {
                a = a.wrapping_mul(i.k);
                None
            }
            Op::Div => {
                a /= i.k;
                None
            }
            Op::Mod => {
                a %= i.k;
                None
            }
            Op::Lsh => {
                a = a.wrapping_shl(i.k);
                None
            }
            Op::Rsh => {
                a >>= i.k;
                None
            }
            Op::Neg => {
                a = a.wrapping_neg();
                None
            }
            Op::JumpAlways => {
                pc = next + i.k as usize;
                continue;
            }
            Op::JumpEqual => Some(a == i.k),
            Op::JumpGreater => Some(a > i.k),
            Op::JumpGreaterEqual => Some(a >= i.k),
            Op::JumpSet => Some((a & i.k) != 0),
            Op::ReturnK => {
                let mut result = decode_action(i.k);
                result.pc = pc;
                return Ok(result);
            }
            Op::ReturnA => {
                let mut result = decode_action(a);
                result.pc = pc;
                return Ok(result);
            }
        };
        pc = match cond {
            Some(true) => next + i.jt as usize,
            Some(false) => next + i.jf as usize,
            None => next,
        };
    }
    Err(Diagnostic {
        pc,
        message: "execution step bound exceeded".into(),
    })
}

pub fn reachable_count(code: &[Instruction]) -> Result<usize, Diagnostic> {
    Ok(code.len() - analyze(code)?.len())
}
