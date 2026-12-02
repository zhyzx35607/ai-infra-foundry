//! Bounded decoder for the analyzer's deliberately small eBPF subset.
//!
//! Input records use the standard 8-byte eBPF layout: opcode, packed dst/src
//! nibbles, signed little-endian offset, and signed little-endian immediate.
//! Supported operations are `EXIT` (0x95), unconditional `JA` (0x05), and
//! register equality/inequality and unsigned-greater-than conditional jumps
//! (`JEQ` 0x15, `JNE` 0x55, `JGT` 0x25). Conditional comparisons use an
//! immediate. Any other opcode, nonzero reserved fields, or out-of-range
//! register is rejected; LD/ALU/calls and pseudo-instructions are out of scope.

use std::fmt;

pub const INSTRUCTION_BYTES: usize = 8;
pub const MAX_INSTRUCTIONS: usize = 65_536;
pub const REGISTER_COUNT: u8 = 11;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Condition {
    Equal,
    NotEqual,
    UnsignedGreater,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Operation {
    Exit,
    Jump {
        offset: i16,
    },
    Branch {
        condition: Condition,
        dst: u8,
        immediate: i32,
        offset: i16,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Instruction {
    /// Zero-based instruction index in the supplied stream.
    pub pc: usize,
    pub operation: Operation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodeError {
    pub pc: usize,
    pub reason: String,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "instruction {}: {}", self.pc, self.reason)
    }
}

impl std::error::Error for DecodeError {}

/// Decode a complete stream. Empty, truncated, and oversized streams fail
/// closed so callers never silently analyze only a prefix.
pub fn decode(bytes: &[u8]) -> Result<Vec<Instruction>, DecodeError> {
    if bytes.is_empty() {
        return Err(DecodeError {
            pc: 0,
            reason: "instruction stream is empty".into(),
        });
    }
    if !bytes.len().is_multiple_of(INSTRUCTION_BYTES) {
        return Err(DecodeError {
            pc: bytes.len() / INSTRUCTION_BYTES,
            reason: format!(
                "truncated instruction: expected {} bytes per record",
                INSTRUCTION_BYTES
            ),
        });
    }
    let count = bytes.len() / INSTRUCTION_BYTES;
    if count > MAX_INSTRUCTIONS {
        return Err(DecodeError {
            pc: MAX_INSTRUCTIONS,
            reason: format!("stream exceeds limit of {MAX_INSTRUCTIONS} instructions"),
        });
    }
    let (records, _) = bytes.as_chunks::<INSTRUCTION_BYTES>();
    records
        .iter()
        .enumerate()
        .map(|(pc, raw)| decode_one(pc, raw))
        .collect()
}

fn decode_one(pc: usize, b: &[u8]) -> Result<Instruction, DecodeError> {
    let fail = |reason: &str| DecodeError {
        pc,
        reason: reason.to_owned(),
    };
    let opcode = b[0];
    let dst = b[1] & 0x0f;
    let src = b[1] >> 4;
    let offset = i16::from_le_bytes([b[2], b[3]]);
    let imm = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    let op = match opcode {
        0x95 => {
            if b[1..].iter().any(|x| *x != 0) {
                return Err(fail("EXIT has nonzero reserved fields"));
            }
            Operation::Exit
        }
        0x05 => {
            if dst != 0 || src != 0 || imm != 0 {
                return Err(fail("JA has nonzero reserved fields"));
            }
            Operation::Jump { offset }
        }
        0x15 | 0x55 | 0x25 => {
            if src != 0 {
                return Err(fail(
                    "register-source comparisons are outside the supported subset",
                ));
            }
            if dst >= REGISTER_COUNT {
                return Err(fail("destination register is outside r0-r10"));
            }
            let condition = match opcode {
                0x15 => Condition::Equal,
                0x55 => Condition::NotEqual,
                _ => Condition::UnsignedGreater,
            };
            Operation::Branch {
                condition,
                dst,
                immediate: imm,
                offset,
            }
        }
        _ => return Err(fail(&format!("unsupported opcode 0x{opcode:02x}"))),
    };
    Ok(Instruction { pc, operation: op })
}
