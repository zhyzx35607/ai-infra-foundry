use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, BufRead};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Xlen {
    X32,
    X64,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub xlen: Xlen,
    pub pipeline_depth: u32,
    pub branch_penalty: u32,
    pub load_use_stalls: u32,
    pub max_line_bytes: usize,
    pub max_instructions: usize,
    pub max_diagnostics: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            xlen: Xlen::X64,
            pipeline_depth: 5,
            branch_penalty: 2,
            load_use_stalls: 1,
            max_line_bytes: 65_536,
            max_instructions: 1_000_000,
            max_diagnostics: 1_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub kind: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Decoded {
    pub mnemonic: String,
    pub class: String,
    pub rd: Option<u8>,
    pub rs1: Option<u8>,
    pub rs2: Option<u8>,
    pub writes_rd: bool,
    pub is_load: bool,
    pub is_branch: bool,
    pub is_control: bool,
    pub direct_target: Option<i64>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Instruction {
    pub line: usize,
    pub pc: u64,
    pub word: u32,
    pub decoded: Option<Decoded>,
    pub unsupported: Option<String>,
    pub target: Option<u64>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct BasicBlock {
    pub start_pc: u64,
    pub end_pc: u64,
    pub instruction_count: usize,
    pub successors: Vec<u64>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Pipeline {
    pub model: String,
    pub retired_instructions: usize,
    pub cycles: u64,
    pub data_hazards: usize,
    pub load_use_stalls: u64,
    pub control_transfers: usize,
    pub control_stalls: u64,
    pub total_stalls: u64,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub xlen: String,
    pub records: usize,
    pub valid_instructions: usize,
    pub unsupported_instructions: usize,
    pub instruction_mix: BTreeMap<String, usize>,
    pub control_flow: ControlFlow,
    pub blocks: Vec<BasicBlock>,
    pub pipeline: Pipeline,
    pub instructions: Vec<Instruction>,
    pub diagnostics: Vec<Diagnostic>,
    pub diagnostics_dropped: usize,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ControlFlow {
    pub branches: usize,
    pub taken_targets_observed: usize,
    pub unique_branch_targets: Vec<u64>,
    pub pc_discontinuities: usize,
}

#[derive(Clone, Copy)]
enum Format {
    R,
    I,
    S,
    B,
    U,
    J,
}
fn sign_extend(value: u32, bits: u32) -> i64 {
    ((value << (32 - bits)) as i32 >> (32 - bits)) as i64
}
fn reg(v: u32) -> Option<u8> {
    let r = ((v >> 7) & 31) as u8;
    (r != 0).then_some(r)
}
fn decode(pc: u64, w: u32, x: Xlen) -> Result<Decoded, String> {
    let op = w & 0x7f;
    let f3 = (w >> 12) & 7;
    let f7 = w >> 25;
    let rd = reg(w);
    if x == Xlen::X32 && matches!(op, 0x1b | 0x3b) {
        return Err("rv64_instruction_in_rv32_mode".into());
    }
    let rs1 = {
        let r = ((w >> 15) & 31) as u8;
        (r != 0).then_some(r)
    };
    let rs2 = {
        let r = ((w >> 20) & 31) as u8;
        (r != 0).then_some(r)
    };
    let (name, class, fmt, write, load, branch, control): (
        String,
        &str,
        Format,
        bool,
        bool,
        bool,
        bool,
    ) = match op {
        0x37 => ("lui".into(), "alu", Format::U, true, false, false, false),
        0x17 => ("auipc".into(), "alu", Format::U, true, false, false, false),
        0x6f => ("jal".into(), "jump", Format::J, true, false, false, true),
        0x67 if f3 == 0 => ("jalr".into(), "jump", Format::I, true, false, false, true),
        0x63 if matches!(f3, 0 | 1 | 4 | 5 | 6 | 7) => (
            match f3 {
                0 => "beq",
                1 => "bne",
                4 => "blt",
                5 => "bge",
                6 => "bltu",
                _ => "bgeu",
            }
            .into(),
            "branch",
            Format::B,
            false,
            false,
            true,
            true,
        ),
        0x03 if matches!(f3, 0 | 1 | 2 | 4 | 5) || (x == Xlen::X64 && matches!(f3, 3 | 6)) => (
            match f3 {
                0 => "lb",
                1 => "lh",
                2 => "lw",
                3 => "ld",
                4 => "lbu",
                5 => "lhu",
                _ => "lwu",
            }
            .into(),
            "load",
            Format::I,
            true,
            true,
            false,
            false,
        ),
        0x23 if matches!(f3, 0..=2) || (x == Xlen::X64 && f3 == 3) => (
            match f3 {
                0 => "sb",
                1 => "sh",
                2 => "sw",
                _ => "sd",
            }
            .into(),
            "store",
            Format::S,
            false,
            false,
            false,
            false,
        ),
        0x13 if f3 == 0 => ("addi".into(), "alu", Format::I, true, false, false, false),
        0x13 if f3 == 2 => ("slti".into(), "alu", Format::I, true, false, false, false),
        0x13 if f3 == 3 => ("sltiu".into(), "alu", Format::I, true, false, false, false),
        0x13 if f3 == 4 => ("xori".into(), "alu", Format::I, true, false, false, false),
        0x13 if f3 == 6 => ("ori".into(), "alu", Format::I, true, false, false, false),
        0x13 if f3 == 7 => ("andi".into(), "alu", Format::I, true, false, false, false),
        0x13 if f3 == 1 && f7 == 0 => ("slli".into(), "alu", Format::I, true, false, false, false),
        0x13 if f3 == 5 && (f7 == 0 || f7 == 0x20) => (
            if f7 == 0 { "srli" } else { "srai" }.into(),
            "alu",
            Format::I,
            true,
            false,
            false,
            false,
        ),
        0x33 if f7 == 0 || (f7 == 0x20 && matches!(f3, 0 | 5)) => (
            match (f3, f7) {
                (0, 0) => "add",
                (0, _) => "sub",
                (1, _) => "sll",
                (2, _) => "slt",
                (3, _) => "sltu",
                (4, _) => "xor",
                (5, 0) => "srl",
                (5, _) => "sra",
                (6, _) => "or",
                _ => "and",
            }
            .into(),
            "alu",
            Format::R,
            true,
            false,
            false,
            false,
        ),
        0x1b if x == Xlen::X64 && f3 == 0 => {
            ("addiw".into(), "alu", Format::I, true, false, false, false)
        }
        0x1b if x == Xlen::X64 && f3 == 1 && f7 == 0 => {
            ("slliw".into(), "alu", Format::I, true, false, false, false)
        }
        0x1b if x == Xlen::X64 && f3 == 5 && (f7 == 0 || f7 == 0x20) => (
            if f7 == 0 { "srliw" } else { "sraiw" }.into(),
            "alu",
            Format::I,
            true,
            false,
            false,
            false,
        ),
        0x3b if x == Xlen::X64 && (f7 == 0 || (f7 == 0x20 && matches!(f3, 0 | 5))) => (
            match (f3, f7) {
                (0, 0) => "addw",
                (0, _) => "subw",
                (1, _) => "sllw",
                (5, 0) => "srlw",
                (5, _) => "sraw",
                _ => return Err("reserved_rv64_word_alu_encoding".into()),
            }
            .into(),
            "alu",
            Format::R,
            true,
            false,
            false,
            false,
        ),
        _ => return Err(unsupported_kind(op, f3, f7, x)),
    };
    let imm = match fmt {
        Format::I => sign_extend(w >> 20, 12),
        Format::S => sign_extend(((w >> 25) << 5) | ((w >> 7) & 31), 12),
        Format::B => sign_extend(
            ((w >> 31) << 12)
                | (((w >> 7) & 1) << 11)
                | (((w >> 25) & 0x3f) << 5)
                | (((w >> 8) & 15) << 1),
            13,
        ),
        Format::U => ((w & 0xfffff000) as i32) as i64,
        Format::J => sign_extend(
            ((w >> 31) << 20)
                | (((w >> 12) & 0xff) << 12)
                | (((w >> 20) & 1) << 11)
                | (((w >> 21) & 0x3ff) << 1),
            21,
        ),
        Format::R => 0,
    };
    let direct_target = if matches!(fmt, Format::B | Format::J) {
        Some((pc as i64).wrapping_add(imm))
    } else {
        None
    };
    Ok(Decoded {
        mnemonic: name,
        class: class.into(),
        rd,
        rs1,
        rs2,
        writes_rd: write && rd.is_some(),
        is_load: load,
        is_branch: branch,
        is_control: control,
        direct_target,
    })
}
fn unsupported_kind(op: u32, f3: u32, f7: u32, x: Xlen) -> String {
    if op == 0x73 {
        "system_instruction_unsupported".into()
    } else if op == 0x2f {
        "atomic_extension_unsupported".into()
    } else if op == 0x07 || op == 0x27 {
        "floating_point_extension_unsupported".into()
    } else if op == 0x33 && f7 == 1 {
        "multiply_divide_extension_unsupported".into()
    } else if op == 0x0f {
        "fence_instruction_unsupported".into()
    } else if op == 0x1b || op == 0x3b {
        if x == Xlen::X32 {
            "rv64_instruction_in_rv32_mode".into()
        } else {
            "reserved_or_unsupported_word_encoding".into()
        }
    } else {
        format!("unsupported_encoding_opcode_{op:02x}_funct3_{f3}_funct7_{f7:02x}")
    }
}
fn field_u64(v: &serde_json::Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        Some(n)
    } else {
        v.as_str()
            .and_then(|s| u64::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).ok())
    }
}
fn push_diag(ds: &mut Vec<Diagnostic>, drop: &mut usize, cap: usize, d: Diagnostic) {
    if ds.len() < cap {
        ds.push(d)
    } else {
        *drop += 1
    }
}
pub fn analyze<R: BufRead>(mut reader: R, cfg: &Config) -> Report {
    let mut records = 0;
    let (mut diagnostics, mut dropped) = (Vec::new(), 0);
    let mut instructions = Vec::new();
    let mut line = Vec::new();
    let mut line_no = 0;
    loop {
        line.clear();
        let has_line = match read_line_limited(&mut reader, &mut line, cfg.max_line_bytes) {
            Ok(value) => value,
            Err(error) => {
                push_diag(
                    &mut diagnostics,
                    &mut dropped,
                    cfg.max_diagnostics,
                    Diagnostic {
                        line: line_no + 1,
                        kind: "io_error".into(),
                        message: error.to_string(),
                    },
                );
                break;
            }
        };
        if !has_line {
            break;
        }
        line_no += 1;
        records += 1;
        if line.len() > cfg.max_line_bytes {
            push_diag(
                &mut diagnostics,
                &mut dropped,
                cfg.max_diagnostics,
                Diagnostic {
                    line: line_no,
                    kind: "record_too_large".into(),
                    message: format!("record exceeds {} bytes", cfg.max_line_bytes),
                },
            );
            continue;
        }
        let value: serde_json::Value = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(error) => {
                push_diag(
                    &mut diagnostics,
                    &mut dropped,
                    cfg.max_diagnostics,
                    Diagnostic {
                        line: line_no,
                        kind: "malformed_json".into(),
                        message: error.to_string(),
                    },
                );
                continue;
            }
        };
        let (pc, word) = (
            value.get("pc").and_then(field_u64),
            value.get("word").and_then(field_u64),
        );
        let (Some(pc), Some(word)) = (pc, word) else {
            push_diag(
                &mut diagnostics,
                &mut dropped,
                cfg.max_diagnostics,
                Diagnostic {
                    line: line_no,
                    kind: "invalid_record".into(),
                    message: "record requires unsigned pc and 32-bit word (integer or hex string)"
                        .into(),
                },
            );
            continue;
        };
        if word > u32::MAX as u64 {
            push_diag(
                &mut diagnostics,
                &mut dropped,
                cfg.max_diagnostics,
                Diagnostic {
                    line: line_no,
                    kind: "word_out_of_range".into(),
                    message: "word must fit in 32 bits".into(),
                },
            );
            continue;
        }
        if instructions.len() >= cfg.max_instructions {
            push_diag(
                &mut diagnostics,
                &mut dropped,
                cfg.max_diagnostics,
                Diagnostic {
                    line: line_no,
                    kind: "instruction_limit".into(),
                    message: format!("instruction limit {} reached", cfg.max_instructions),
                },
            );
            break;
        }
        let word = word as u32;
        match decode(pc, word, cfg.xlen) {
            Ok(decoded) => {
                let target = decoded.direct_target.map(|value| value as u64);
                instructions.push(Instruction {
                    line: line_no,
                    pc,
                    word,
                    decoded: Some(decoded),
                    unsupported: None,
                    target,
                });
            }
            Err(kind) => instructions.push(Instruction {
                line: line_no,
                pc,
                word,
                decoded: None,
                unsupported: Some(kind),
                target: None,
            }),
        }
    }
    let mut mix = BTreeMap::new();
    let mut targets = BTreeMap::<u64, usize>::new();
    let (
        mut branches,
        mut controls,
        mut hazards,
        mut load_stalls,
        mut control_stalls,
        mut discontinuities,
    ) = (0, 0, 0, 0u64, 0u64, 0);
    let (mut previous, mut previous_pc): (Option<Decoded>, Option<u64>) = (None, None);
    for instruction in &instructions {
        if previous_pc.is_some_and(|pc| instruction.pc != pc.wrapping_add(4)) {
            discontinuities += 1;
        }
        previous_pc = Some(instruction.pc);
        if let Some(decoded) = &instruction.decoded {
            *mix.entry(decoded.mnemonic.clone()).or_insert(0) += 1;
            if decoded.is_control {
                controls += 1;
                control_stalls += cfg.branch_penalty as u64;
            }
            if decoded.is_branch {
                branches += 1;
                if let Some(target) = instruction.target {
                    *targets.entry(target).or_insert(0) += 1;
                }
            }
            if let Some(prior) = &previous {
                let dependent = [decoded.rs1, decoded.rs2]
                    .into_iter()
                    .flatten()
                    .any(|register| prior.writes_rd && prior.rd == Some(register));
                if dependent {
                    hazards += 1;
                    if prior.is_load {
                        load_stalls += cfg.load_use_stalls as u64;
                    }
                }
            }
            previous = Some(decoded.clone());
        } else {
            previous = None;
        }
    }
    let blocks = make_blocks(&instructions);
    let unique_branch_targets = targets.keys().copied().collect();
    let retired = instructions
        .iter()
        .filter(|instruction| instruction.decoded.is_some())
        .count();
    let total_stalls = load_stalls + control_stalls;
    let cycles = retired as u64 + total_stalls + cfg.pipeline_depth.saturating_sub(1) as u64;
    Report { xlen: if cfg.xlen == Xlen::X32 { "RV32I" } else { "RV64I" }.into(), records, valid_instructions: retired, unsupported_instructions: instructions.len() - retired, instruction_mix: mix, control_flow: ControlFlow { branches, taken_targets_observed: targets.values().sum(), unique_branch_targets, pc_discontinuities: discontinuities }, blocks, pipeline: Pipeline { model: format!("{}-stage in-order; configurable one-cycle load-use penalty; {}-cycle control penalty", cfg.pipeline_depth, cfg.branch_penalty), retired_instructions: retired, cycles, data_hazards: hazards, load_use_stalls: load_stalls, control_transfers: controls, control_stalls, total_stalls }, instructions, diagnostics, diagnostics_dropped: dropped }
}

fn read_line_limited<R: BufRead>(r: &mut R, buf: &mut Vec<u8>, cap: usize) -> io::Result<bool> {
    let mut too_long = false;
    loop {
        let (n, ended) = {
            let available = r.fill_buf()?;
            if available.is_empty() {
                return Ok(!buf.is_empty() || too_long);
            }
            let n = available
                .iter()
                .position(|&b| b == b'\n')
                .map_or(available.len(), |p| p + 1);
            if !too_long {
                if buf.len() + n <= cap {
                    buf.extend_from_slice(&available[..n])
                } else {
                    too_long = true;
                    buf.clear()
                }
            }
            (n, available[n - 1] == b'\n')
        };
        r.consume(n);
        if ended {
            return Ok(true);
        }
    }
}
fn make_blocks(ins: &[Instruction]) -> Vec<BasicBlock> {
    let mut leaders = std::collections::BTreeSet::new();
    let pcs: std::collections::BTreeSet<u64> =
        ins.iter().map(|instruction| instruction.pc).collect();
    if let Some(first) = ins.first() {
        leaders.insert(first.pc);
    }
    for (index, instruction) in ins.iter().enumerate() {
        if let Some(decoded) = &instruction.decoded {
            if decoded.is_control {
                if let Some(target) = instruction.target.filter(|target| pcs.contains(target)) {
                    leaders.insert(target);
                }
                if let Some(next) = ins.get(index + 1) {
                    leaders.insert(next.pc);
                }
            }
        }
        if let Some(next) = ins.get(index + 1) {
            if next.pc != instruction.pc.wrapping_add(4) {
                leaders.insert(next.pc);
            }
        }
    }
    let mut out = Vec::new();
    let mut start = 0;
    while start < ins.len() {
        let mut end = start;
        while end + 1 < ins.len()
            && !ins[end].decoded.as_ref().is_some_and(|d| d.is_control)
            && !leaders.contains(&ins[end + 1].pc)
        {
            end += 1
        }
        let chunk = &ins[start..=end];
        let last = &chunk[chunk.len() - 1];
        let mut succ = Vec::new();
        if let Some(d) = &last.decoded {
            if let Some(t) = last.target {
                succ.push(t)
            }
            if !matches!(d.mnemonic.as_str(), "jal") || d.is_branch {
                if let Some(n) = last.pc.checked_add(4) {
                    succ.push(n)
                }
            }
        } else if let Some(n) = last.pc.checked_add(4) {
            succ.push(n)
        }
        succ.sort_unstable();
        succ.dedup();
        out.push(BasicBlock {
            start_pc: chunk[0].pc,
            end_pc: last.pc,
            instruction_count: chunk.len(),
            successors: succ,
        });
        start = end + 1
    }
    out
}
