pub mod decode;

pub use decode::{DecodeXlen as Xlen, Decoded};

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead};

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
pub struct ControlFlow {
    pub branches: usize,
    pub taken_targets_observed: usize,
    pub unique_branch_targets: Vec<u64>,
    pub pc_discontinuities: usize,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineStatus {
    Eof,
    Line { too_long: bool, nonblank: bool },
}

pub fn analyze<R: BufRead>(mut reader: R, config: &Config) -> Report {
    let mut records = 0;
    let mut diagnostics = Vec::new();
    let mut diagnostics_dropped = 0;
    let mut instructions = Vec::new();
    let mut record_positions = Vec::new();
    let mut line = Vec::new();
    let mut line_number = 0;

    loop {
        line.clear();
        let status = match read_line_limited(&mut reader, &mut line, config.max_line_bytes) {
            Ok(status) => status,
            Err(error) => {
                push_diagnostic(
                    &mut diagnostics,
                    &mut diagnostics_dropped,
                    config.max_diagnostics,
                    Diagnostic {
                        line: line_number + 1,
                        kind: "io_error".into(),
                        message: error.to_string(),
                    },
                );
                break;
            }
        };

        let LineStatus::Line { too_long, nonblank } = status else {
            break;
        };
        line_number += 1;
        if !nonblank {
            continue;
        }
        records += 1;
        if too_long {
            push_diagnostic(
                &mut diagnostics,
                &mut diagnostics_dropped,
                config.max_diagnostics,
                Diagnostic {
                    line: line_number,
                    kind: "record_too_large".into(),
                    message: format!(
                        "record exceeds the configured {}-byte limit",
                        config.max_line_bytes
                    ),
                },
            );
            continue;
        }

        let value: serde_json::Value = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(error) => {
                push_diagnostic(
                    &mut diagnostics,
                    &mut diagnostics_dropped,
                    config.max_diagnostics,
                    Diagnostic {
                        line: line_number,
                        kind: "malformed_json".into(),
                        message: error.to_string(),
                    },
                );
                continue;
            }
        };

        let pc = value.get("pc").and_then(field_u64);
        let word = value.get("word").and_then(field_u64);
        let (Some(pc), Some(word)) = (pc, word) else {
            push_diagnostic(
                &mut diagnostics,
                &mut diagnostics_dropped,
                config.max_diagnostics,
                Diagnostic {
                    line: line_number,
                    kind: "invalid_record".into(),
                    message: "record requires unsigned pc and 32-bit word (integer or hex string)"
                        .into(),
                },
            );
            continue;
        };
        if config.xlen == Xlen::X32 && pc > u32::MAX as u64 {
            push_diagnostic(
                &mut diagnostics,
                &mut diagnostics_dropped,
                config.max_diagnostics,
                Diagnostic {
                    line: line_number,
                    kind: "pc_out_of_range".into(),
                    message: "pc must fit in 32 bits in RV32 mode".into(),
                },
            );
            continue;
        }
        if word > u32::MAX as u64 {
            push_diagnostic(
                &mut diagnostics,
                &mut diagnostics_dropped,
                config.max_diagnostics,
                Diagnostic {
                    line: line_number,
                    kind: "word_out_of_range".into(),
                    message: "word must fit in 32 bits".into(),
                },
            );
            continue;
        }
        if instructions.len() >= config.max_instructions {
            push_diagnostic(
                &mut diagnostics,
                &mut diagnostics_dropped,
                config.max_diagnostics,
                Diagnostic {
                    line: line_number,
                    kind: "instruction_limit".into(),
                    message: format!("instruction limit {} reached", config.max_instructions),
                },
            );
            break;
        }

        let word = word as u32;
        let decoded = decode::decode(pc, word, decode_xlen(config.xlen));
        let (decoded, unsupported, target) = match decoded {
            Ok(decoded) => {
                let target = decoded.direct_target;
                (Some(decoded), None, target)
            }
            Err(error) => (None, Some(error.code()), None),
        };
        instructions.push(Instruction {
            line: line_number,
            pc,
            word,
            decoded,
            unsupported,
            target,
        });
        record_positions.push(records);
    }

    build_report(
        config,
        records,
        instructions,
        record_positions,
        diagnostics,
        diagnostics_dropped,
    )
}

fn decode_xlen(xlen: Xlen) -> decode::DecodeXlen {
    match xlen {
        Xlen::X32 => decode::DecodeXlen::X32,
        Xlen::X64 => decode::DecodeXlen::X64,
    }
}

fn build_report(
    config: &Config,
    records: usize,
    instructions: Vec<Instruction>,
    record_positions: Vec<usize>,
    diagnostics: Vec<Diagnostic>,
    diagnostics_dropped: usize,
) -> Report {
    let mut instruction_mix = BTreeMap::new();
    let mut branch_targets = BTreeSet::new();
    let mut branches = 0;
    let mut taken_targets_observed = 0;
    let mut control_transfers = 0;
    let mut data_hazards = 0;
    let mut load_use_stalls = 0u64;
    let mut control_stalls = 0u64;
    let mut pc_discontinuities = 0;
    let mut previous: Option<&Decoded> = None;

    for (index, instruction) in instructions.iter().enumerate() {
        let adjacent_to_previous =
            index > 0 && record_positions[index] == record_positions[index - 1].saturating_add(1);
        if adjacent_to_previous
            && instruction.pc != sequential_pc(instructions[index - 1].pc, config.xlen)
        {
            pc_discontinuities += 1;
        }

        let Some(decoded) = &instruction.decoded else {
            previous = None;
            continue;
        };

        *instruction_mix.entry(decoded.mnemonic.clone()).or_insert(0) += 1;
        if decoded.is_control {
            control_transfers += 1;
            control_stalls += config.branch_penalty as u64;
        }
        if decoded.is_branch {
            branches += 1;
            if let Some(target) = instruction.target {
                branch_targets.insert(target);
                if adjacent_to_previous_record(
                    index,
                    &record_positions,
                    &instructions,
                    target,
                    config.xlen,
                ) {
                    taken_targets_observed += 1;
                }
            }
        }

        if adjacent_to_previous {
            if let Some(prior) = previous {
                let has_dependency = [decoded.rs1, decoded.rs2]
                    .into_iter()
                    .flatten()
                    .any(|register| prior.writes_rd && prior.rd == Some(register));
                if has_dependency {
                    data_hazards += 1;
                    if prior.is_load {
                        load_use_stalls += config.load_use_stalls as u64;
                    }
                }
            }
        }
        previous = Some(decoded);
    }

    let blocks = make_blocks(&instructions, &record_positions, config.xlen);
    let retired_instructions = instructions
        .iter()
        .filter(|instruction| instruction.decoded.is_some())
        .count();
    let total_stalls = load_use_stalls + control_stalls;
    let cycles = if retired_instructions == 0 {
        0
    } else {
        retired_instructions as u64 + total_stalls + config.pipeline_depth.saturating_sub(1) as u64
    };

    Report {
        xlen: match config.xlen {
            Xlen::X32 => "RV32I",
            Xlen::X64 => "RV64I",
        }
        .into(),
        records,
        valid_instructions: retired_instructions,
        unsupported_instructions: instructions.len() - retired_instructions,
        instruction_mix,
        control_flow: ControlFlow {
            branches,
            taken_targets_observed,
            unique_branch_targets: branch_targets.into_iter().collect(),
            pc_discontinuities,
        },
        blocks,
        pipeline: Pipeline {
            model: format!(
                "{}-stage in-order pipeline, load-use penalty {}, control-transfer penalty {}",
                config.pipeline_depth, config.load_use_stalls, config.branch_penalty
            ),
            retired_instructions,
            cycles,
            data_hazards,
            load_use_stalls,
            control_transfers,
            control_stalls,
            total_stalls,
        },
        instructions,
        diagnostics,
        diagnostics_dropped,
    }
}

fn adjacent_to_previous_record(
    index: usize,
    record_positions: &[usize],
    instructions: &[Instruction],
    target: u64,
    xlen: Xlen,
) -> bool {
    let Some(next_index) = index.checked_add(1) else {
        return false;
    };
    let (Some(current_position), Some(next_position), Some(next_instruction)) = (
        record_positions.get(index),
        record_positions.get(next_index),
        instructions.get(next_index),
    ) else {
        return false;
    };
    *next_position == current_position.saturating_add(1)
        && target != sequential_pc(instructions[index].pc, xlen)
        && next_instruction.pc == target
}

fn make_blocks(
    instructions: &[Instruction],
    record_positions: &[usize],
    xlen: Xlen,
) -> Vec<BasicBlock> {
    let mut known_pcs = BTreeSet::new();
    let mut target_pcs = BTreeSet::new();
    for instruction in instructions {
        known_pcs.insert(instruction.pc);
    }
    for instruction in instructions {
        if instruction
            .decoded
            .as_ref()
            .is_some_and(|decoded| decoded.is_control)
        {
            if let Some(target) = instruction
                .target
                .filter(|target| known_pcs.contains(target))
            {
                target_pcs.insert(target);
            }
        }
    }

    let mut leaders = vec![false; instructions.len()];
    if !leaders.is_empty() {
        leaders[0] = true;
    }
    for (index, instruction) in instructions.iter().enumerate() {
        leaders[index] |= target_pcs.contains(&instruction.pc);
        if let Some(next) = instructions.get(index + 1) {
            if instruction
                .decoded
                .as_ref()
                .is_some_and(|decoded| decoded.is_control)
                || record_positions[index + 1] != record_positions[index].saturating_add(1)
                || next.pc != sequential_pc(instruction.pc, xlen)
            {
                leaders[index + 1] = true;
            }
        }
    }

    let mut blocks = Vec::new();
    let mut start = 0;
    while start < instructions.len() {
        let mut end = start;
        while end + 1 < instructions.len()
            && !instructions[end]
                .decoded
                .as_ref()
                .is_some_and(|decoded| decoded.is_control)
            && !leaders[end + 1]
        {
            end += 1;
        }

        let first = &instructions[start];
        let last = &instructions[end];
        let mut successors = Vec::new();
        if let Some(target) = last.target {
            successors.push(target);
        }
        let can_fall_through = last
            .decoded
            .as_ref()
            .is_none_or(|decoded| !decoded.is_control || decoded.is_branch);
        if can_fall_through {
            successors.push(sequential_pc(last.pc, xlen));
        }
        successors.sort_unstable();
        successors.dedup();
        blocks.push(BasicBlock {
            start_pc: first.pc,
            end_pc: last.pc,
            instruction_count: end - start + 1,
            successors,
        });
        start = end + 1;
    }
    blocks
}

fn sequential_pc(pc: u64, xlen: Xlen) -> u64 {
    let next = pc.wrapping_add(4);
    match xlen {
        Xlen::X32 => next as u32 as u64,
        Xlen::X64 => next,
    }
}

fn field_u64(value: &serde_json::Value) -> Option<u64> {
    if let Some(number) = value.as_u64() {
        Some(number)
    } else {
        value
            .as_str()
            .and_then(|text| u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok())
    }
}

fn push_diagnostic(
    diagnostics: &mut Vec<Diagnostic>,
    dropped: &mut usize,
    limit: usize,
    diagnostic: Diagnostic,
) {
    if diagnostics.len() < limit {
        diagnostics.push(diagnostic);
    } else {
        *dropped += 1;
    }
}

fn read_line_limited<R: BufRead>(
    reader: &mut R,
    buffer: &mut Vec<u8>,
    limit: usize,
) -> io::Result<LineStatus> {
    let mut too_long = false;
    let mut has_line = false;
    let mut nonblank = false;

    loop {
        let (consumed, ended) = {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                return Ok(if has_line {
                    LineStatus::Line { too_long, nonblank }
                } else {
                    LineStatus::Eof
                });
            }

            let newline = available.iter().position(|&byte| byte == b'\n');
            let content_length = newline.unwrap_or(available.len());
            let consumed = content_length + usize::from(newline.is_some());
            has_line = true;
            nonblank |= available[..content_length]
                .iter()
                .any(|byte| !byte.is_ascii_whitespace());
            if !too_long {
                if content_length > limit.saturating_sub(buffer.len()) {
                    too_long = true;
                } else {
                    buffer.extend_from_slice(&available[..content_length]);
                }
            }
            (consumed, newline.is_some())
        };
        reader.consume(consumed);
        if ended {
            return Ok(LineStatus::Line { too_long, nonblank });
        }
    }
}
