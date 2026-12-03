use serde::Serialize;
use std::fmt;

/// The base integer register width used when validating opcode availability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeXlen {
    X32,
    X64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Decoded {
    pub mnemonic: String,
    pub class: String,
    /// Destination register, omitted for instructions that do not write a GPR
    /// and for writes to x0 (which is not a pipeline dependency).
    pub rd: Option<u8>,
    /// Actual source registers only; immediate bits are never reported as rs2.
    pub rs1: Option<u8>,
    pub rs2: Option<u8>,
    pub writes_rd: bool,
    pub is_load: bool,
    pub is_branch: bool,
    pub is_control: bool,
    /// XLEN-wrapped PC-relative target for branches and JAL.
    pub direct_target: Option<u64>,
}

/// Typed decoder failures. Unsupported extensions and malformed/reserved base
/// encodings are kept distinct so reports can account for them explicitly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Unsupported(UnsupportedKind),
    Reserved(ReservedKind),
    RequiresRv64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsupportedKind {
    Compressed,
    System,
    Fence,
    Atomic,
    FloatingPoint,
    Vector,
    MultiplyDivide,
    UnknownOpcode { opcode: u8, funct3: u8, funct7: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReservedKind {
    FunctionEncoding { opcode: u8, funct3: u8, funct7: u8 },
    ShiftImmediate,
}

impl DecodeError {
    /// Stable string code suitable for a compact JSON diagnostic field.
    pub fn code(&self) -> String {
        match self {
            Self::Unsupported(UnsupportedKind::Compressed) => {
                "compressed_instruction_unsupported".into()
            }
            Self::Unsupported(UnsupportedKind::System) => "system_instruction_unsupported".into(),
            Self::Unsupported(UnsupportedKind::Fence) => "fence_instruction_unsupported".into(),
            Self::Unsupported(UnsupportedKind::Atomic) => "atomic_extension_unsupported".into(),
            Self::Unsupported(UnsupportedKind::FloatingPoint) => {
                "floating_point_extension_unsupported".into()
            }
            Self::Unsupported(UnsupportedKind::Vector) => "vector_extension_unsupported".into(),
            Self::Unsupported(UnsupportedKind::MultiplyDivide) => {
                "multiply_divide_extension_unsupported".into()
            }
            Self::Unsupported(UnsupportedKind::UnknownOpcode {
                opcode,
                funct3,
                funct7,
            }) => format!(
                "unsupported_encoding_opcode_{opcode:02x}_funct3_{funct3}_funct7_{funct7:02x}"
            ),
            Self::Reserved(ReservedKind::FunctionEncoding {
                opcode,
                funct3,
                funct7,
            }) => {
                format!("reserved_encoding_opcode_{opcode:02x}_funct3_{funct3}_funct7_{funct7:02x}")
            }
            Self::Reserved(ReservedKind::ShiftImmediate) => {
                "reserved_shift_immediate_encoding".into()
            }
            Self::RequiresRv64 => "rv64_instruction_in_rv32_mode".into(),
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.code())
    }
}

impl std::error::Error for DecodeError {}

#[derive(Clone, Copy)]
enum Format {
    R,
    I,
    S,
    B,
    U,
    J,
}

#[derive(Clone, Copy)]
struct Spec {
    mnemonic: &'static str,
    class: &'static str,
    format: Format,
    writes_rd: bool,
    is_load: bool,
    is_branch: bool,
    is_control: bool,
}

fn sign_extend(value: u32, bits: u32) -> i64 {
    ((value << (32 - bits)) as i32 >> (32 - bits)) as i64
}

fn register(field: u32) -> Option<u8> {
    let value = field as u8;
    (value != 0).then_some(value)
}

fn reserved(opcode: u32, funct3: u32, funct7: u32) -> DecodeError {
    DecodeError::Reserved(ReservedKind::FunctionEncoding {
        opcode: opcode as u8,
        funct3: funct3 as u8,
        funct7: funct7 as u8,
    })
}

/// Decode one 32-bit instruction word. The function validates every supported
/// opcode's function fields and shift-immediate high bits before returning any
/// architectural meaning. PC-relative targets use wrapping address arithmetic
/// at the selected XLEN, as RISC-V address addition does.
pub fn decode(pc: u64, word: u32, xlen: DecodeXlen) -> Result<Decoded, DecodeError> {
    if word & 0b11 != 0b11 {
        return Err(DecodeError::Unsupported(UnsupportedKind::Compressed));
    }

    let opcode = word & 0x7f;
    let funct3 = (word >> 12) & 0x7;
    let funct7 = word >> 25;
    if xlen == DecodeXlen::X32 && matches!(opcode, 0x1b | 0x3b) {
        return Err(DecodeError::RequiresRv64);
    }

    let spec = match opcode {
        0x37 => Spec {
            mnemonic: "lui",
            class: "alu",
            format: Format::U,
            writes_rd: true,
            is_load: false,
            is_branch: false,
            is_control: false,
        },
        0x17 => Spec {
            mnemonic: "auipc",
            class: "alu",
            format: Format::U,
            writes_rd: true,
            is_load: false,
            is_branch: false,
            is_control: false,
        },
        0x6f => Spec {
            mnemonic: "jal",
            class: "jump",
            format: Format::J,
            writes_rd: true,
            is_load: false,
            is_branch: false,
            is_control: true,
        },
        0x67 if funct3 == 0 => Spec {
            mnemonic: "jalr",
            class: "jump",
            format: Format::I,
            writes_rd: true,
            is_load: false,
            is_branch: false,
            is_control: true,
        },
        0x67 => return Err(reserved(opcode, funct3, funct7)),
        0x63 => {
            let mnemonic = match funct3 {
                0 => "beq",
                1 => "bne",
                4 => "blt",
                5 => "bge",
                6 => "bltu",
                7 => "bgeu",
                _ => return Err(reserved(opcode, funct3, funct7)),
            };
            Spec {
                mnemonic,
                class: "branch",
                format: Format::B,
                writes_rd: false,
                is_load: false,
                is_branch: true,
                is_control: true,
            }
        }
        0x03 => {
            let mnemonic = match funct3 {
                0 => "lb",
                1 => "lh",
                2 => "lw",
                3 if xlen == DecodeXlen::X64 => "ld",
                4 => "lbu",
                5 => "lhu",
                6 if xlen == DecodeXlen::X64 => "lwu",
                _ => return Err(reserved(opcode, funct3, funct7)),
            };
            Spec {
                mnemonic,
                class: "load",
                format: Format::I,
                writes_rd: true,
                is_load: true,
                is_branch: false,
                is_control: false,
            }
        }
        0x23 => {
            let mnemonic = match funct3 {
                0 => "sb",
                1 => "sh",
                2 => "sw",
                3 if xlen == DecodeXlen::X64 => "sd",
                _ => return Err(reserved(opcode, funct3, funct7)),
            };
            Spec {
                mnemonic,
                class: "store",
                format: Format::S,
                writes_rd: false,
                is_load: false,
                is_branch: false,
                is_control: false,
            }
        }
        0x13 => {
            let mnemonic = match funct3 {
                0 => "addi",
                1 => {
                    let shamt_bits = if xlen == DecodeXlen::X64 { 6 } else { 5 };
                    if word >> (20 + shamt_bits) != 0 {
                        return Err(DecodeError::Reserved(ReservedKind::ShiftImmediate));
                    }
                    "slli"
                }
                2 => "slti",
                3 => "sltiu",
                4 => "xori",
                5 => {
                    let shamt_bits = if xlen == DecodeXlen::X64 { 6 } else { 5 };
                    let high = (word >> (20 + shamt_bits)) & ((1 << (12 - shamt_bits)) - 1);
                    let arithmetic = 1 << (10 - shamt_bits);
                    match high {
                        0 => "srli",
                        value if value == arithmetic => "srai",
                        _ => return Err(DecodeError::Reserved(ReservedKind::ShiftImmediate)),
                    }
                }
                6 => "ori",
                7 => "andi",
                _ => unreachable!(),
            };
            Spec {
                mnemonic,
                class: "alu",
                format: Format::I,
                writes_rd: true,
                is_load: false,
                is_branch: false,
                is_control: false,
            }
        }
        0x33 => {
            if funct7 == 1 {
                return Err(DecodeError::Unsupported(UnsupportedKind::MultiplyDivide));
            }
            let mnemonic = match (funct3, funct7) {
                (0, 0) => "add",
                (0, 0x20) => "sub",
                (1, 0) => "sll",
                (2, 0) => "slt",
                (3, 0) => "sltu",
                (4, 0) => "xor",
                (5, 0) => "srl",
                (5, 0x20) => "sra",
                (6, 0) => "or",
                (7, 0) => "and",
                _ => return Err(reserved(opcode, funct3, funct7)),
            };
            Spec {
                mnemonic,
                class: "alu",
                format: Format::R,
                writes_rd: true,
                is_load: false,
                is_branch: false,
                is_control: false,
            }
        }
        0x1b if xlen == DecodeXlen::X64 => {
            let mnemonic = match funct3 {
                0 => "addiw",
                1 if funct7 == 0 => "slliw",
                1 => return Err(DecodeError::Reserved(ReservedKind::ShiftImmediate)),
                5 if funct7 == 0 => "srliw",
                5 if funct7 == 0x20 => "sraiw",
                5 => return Err(DecodeError::Reserved(ReservedKind::ShiftImmediate)),
                _ => return Err(reserved(opcode, funct3, funct7)),
            };
            Spec {
                mnemonic,
                class: "alu",
                format: Format::I,
                writes_rd: true,
                is_load: false,
                is_branch: false,
                is_control: false,
            }
        }
        0x3b if xlen == DecodeXlen::X64 => {
            if funct7 == 1 {
                return Err(DecodeError::Unsupported(UnsupportedKind::MultiplyDivide));
            }
            let mnemonic = match (funct3, funct7) {
                (0, 0) => "addw",
                (0, 0x20) => "subw",
                (1, 0) => "sllw",
                (5, 0) => "srlw",
                (5, 0x20) => "sraw",
                _ => return Err(reserved(opcode, funct3, funct7)),
            };
            Spec {
                mnemonic,
                class: "alu",
                format: Format::R,
                writes_rd: true,
                is_load: false,
                is_branch: false,
                is_control: false,
            }
        }
        0x0f => return Err(DecodeError::Unsupported(UnsupportedKind::Fence)),
        0x2f => return Err(DecodeError::Unsupported(UnsupportedKind::Atomic)),
        0x07 | 0x27 | 0x43 | 0x47 | 0x4b | 0x4f | 0x53 => {
            return Err(DecodeError::Unsupported(UnsupportedKind::FloatingPoint))
        }
        0x57 => return Err(DecodeError::Unsupported(UnsupportedKind::Vector)),
        0x73 => return Err(DecodeError::Unsupported(UnsupportedKind::System)),
        0x1b | 0x3b => return Err(DecodeError::RequiresRv64),
        _ => {
            return Err(DecodeError::Unsupported(UnsupportedKind::UnknownOpcode {
                opcode: opcode as u8,
                funct3: funct3 as u8,
                funct7: funct7 as u8,
            }))
        }
    };

    let raw_rd = ((word >> 7) & 0x1f) as u8;
    let rd = if spec.writes_rd {
        register(raw_rd as u32)
    } else {
        None
    };
    let raw_rs1 = (word >> 15) & 0x1f;
    let raw_rs2 = (word >> 20) & 0x1f;
    let (rs1, rs2) = match spec.format {
        Format::R | Format::S | Format::B => (register(raw_rs1), register(raw_rs2)),
        Format::I => (register(raw_rs1), None),
        Format::U | Format::J => (None, None),
    };

    let immediate = match spec.format {
        Format::I => sign_extend(word >> 20, 12),
        Format::S => sign_extend(((word >> 25) << 5) | ((word >> 7) & 0x1f), 12),
        Format::B => sign_extend(
            ((word >> 31) << 12)
                | (((word >> 7) & 1) << 11)
                | (((word >> 25) & 0x3f) << 5)
                | (((word >> 8) & 0xf) << 1),
            13,
        ),
        Format::U => ((word & 0xffff_f000) as i32) as i64,
        Format::J => sign_extend(
            ((word >> 31) << 20)
                | (((word >> 12) & 0xff) << 12)
                | (((word >> 20) & 1) << 11)
                | (((word >> 21) & 0x3ff) << 1),
            21,
        ),
        Format::R => 0,
    };
    let direct_target = matches!(spec.format, Format::B | Format::J).then(|| {
        let sum = pc.wrapping_add(immediate as u64);
        if xlen == DecodeXlen::X32 {
            sum as u32 as u64
        } else {
            sum
        }
    });

    Ok(Decoded {
        mnemonic: spec.mnemonic.into(),
        class: spec.class.into(),
        rd,
        rs1,
        rs2,
        writes_rd: rd.is_some(),
        is_load: spec.is_load,
        is_branch: spec.is_branch,
        is_control: spec.is_control,
        direct_target,
    })
}

#[cfg(test)]
mod tests {
    use super::{decode, DecodeError, DecodeXlen, ReservedKind, UnsupportedKind};

    #[test]
    fn rejects_reserved_shift_fields_in_both_widths() {
        let rv32_slli_shamt_high = 0x0200_1093;
        let rv64_slli_shamt_high = 0x0400_1093;
        assert_eq!(
            decode(0, rv32_slli_shamt_high, DecodeXlen::X32),
            Err(DecodeError::Reserved(ReservedKind::ShiftImmediate))
        );
        assert_eq!(
            decode(0, rv64_slli_shamt_high, DecodeXlen::X64),
            Err(DecodeError::Reserved(ReservedKind::ShiftImmediate))
        );
    }

    #[test]
    fn immediate_bits_are_not_reported_as_register_sources() {
        let addi = decode(0, 0xfff1_0093, DecodeXlen::X64).unwrap();
        assert_eq!(addi.mnemonic, "addi");
        assert_eq!(addi.rs1, Some(2));
        assert_eq!(addi.rs2, None);
        assert_eq!(addi.rd, Some(1));
    }

    #[test]
    fn negative_branch_target_wraps_and_compressed_words_are_explicit() {
        let branch_back = 0xfe00_0ee3; // beq x0, x0, -4
        let decoded = decode(0, branch_back, DecodeXlen::X32).unwrap();
        assert_eq!(decoded.direct_target, Some(u32::MAX as u64 - 3));
        assert_eq!(
            decode(0, 0x0000_0001, DecodeXlen::X32),
            Err(DecodeError::Unsupported(UnsupportedKind::Compressed))
        );
    }

    #[test]
    fn rv64_load_width_and_rv32_mode_errors_are_distinct() {
        let ld = decode(0, 0x0000_3083, DecodeXlen::X64).unwrap();
        assert_eq!(ld.mnemonic, "ld");
        assert_eq!(
            decode(0, 0x0000_101b, DecodeXlen::X32),
            Err(DecodeError::RequiresRv64)
        );
    }
}
