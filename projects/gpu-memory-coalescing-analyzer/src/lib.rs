use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt};

pub mod legacy;
pub use legacy::{Analysis, Device, Scenario, Warp, Workload};

pub const MAX_INSTRUCTIONS: usize = 100_000;
pub const MAX_WARP_WIDTH: u32 = 128;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Trace {
    pub version: u32,
    pub instructions: Vec<Instruction>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Instruction {
    pub operation: Operation,
    pub lanes: Vec<LaneAccess>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Read,
    Write,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LaneAccess {
    pub address: u64,
    pub width: u32,
    #[serde(default = "enabled")]
    pub active: bool,
}

fn enabled() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccessPolicy {
    PerInstruction,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub warp_width: u32,
    pub sector_size: u32,
    pub policy: AccessPolicy,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct InstructionMetrics {
    pub index: usize,
    pub operation: Operation,
    pub active_lanes: u32,
    pub useful_bytes: u64,
    pub transferred_bytes: u64,
    pub transactions: u64,
    pub sector_utilization: f64,
    pub sectors: Vec<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub version: u32,
    pub config: Config,
    pub assumptions: Vec<String>,
    pub instructions: Vec<InstructionMetrics>,
    pub aggregate: AggregateMetrics,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AggregateMetrics {
    pub useful_bytes: u64,
    pub transferred_bytes: u64,
    pub transactions: u64,
    pub sector_utilization: f64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AnalyzeError {
    Version(u32),
    InvalidGeometry,
    TooManyInstructions(usize),
    LaneCount {
        index: usize,
        count: usize,
        warp: u32,
    },
    InvalidWidth {
        index: usize,
        lane: usize,
    },
    AddressOverflow {
        index: usize,
        lane: usize,
    },
}

impl fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AnalyzeError {}

pub fn analyze(trace: &Trace, config: Config) -> Result<Report, AnalyzeError> {
    if trace.version != 1 {
        return Err(AnalyzeError::Version(trace.version));
    }
    if config.warp_width == 0 || config.warp_width > MAX_WARP_WIDTH || config.sector_size == 0 {
        return Err(AnalyzeError::InvalidGeometry);
    }
    if trace.instructions.len() > MAX_INSTRUCTIONS {
        return Err(AnalyzeError::TooManyInstructions(trace.instructions.len()));
    }
    let mut instructions = Vec::with_capacity(trace.instructions.len());
    let (mut useful, mut transferred, mut transactions) = (0u64, 0u64, 0u64);
    for (index, instruction) in trace.instructions.iter().enumerate() {
        if instruction.lanes.len() > config.warp_width as usize {
            return Err(AnalyzeError::LaneCount {
                index,
                count: instruction.lanes.len(),
                warp: config.warp_width,
            });
        }
        let mut sectors = BTreeSet::new();
        let mut instruction_useful = 0u64;
        let mut active_lanes = 0;
        for (lane, access) in instruction.lanes.iter().enumerate() {
            if !access.active {
                continue;
            }
            if access.width == 0 {
                return Err(AnalyzeError::InvalidWidth { index, lane });
            }
            let end = access
                .address
                .checked_add(u64::from(access.width) - 1)
                .ok_or(AnalyzeError::AddressOverflow { index, lane })?;
            instruction_useful += u64::from(access.width);
            active_lanes += 1;
            let first = access.address / u64::from(config.sector_size);
            let last = end / u64::from(config.sector_size);
            for sector in first..=last {
                sectors.insert(sector);
            }
        }
        let count = sectors.len() as u64;
        let bytes = count * u64::from(config.sector_size);
        useful += instruction_useful;
        transferred += bytes;
        transactions += count;
        instructions.push(InstructionMetrics {
            index,
            operation: instruction.operation,
            active_lanes,
            useful_bytes: instruction_useful,
            transferred_bytes: bytes,
            transactions: count,
            sector_utilization: if bytes == 0 {
                0.0
            } else {
                instruction_useful as f64 / bytes as f64
            },
            sectors: sectors.into_iter().collect(),
        });
    }
    Ok(Report {
        version: 1,
        config,
        assumptions: vec![
            "Each distinct sector touched by active lanes generates one transaction per instruction.".into(),
            "Accesses spanning sector boundaries touch every intersected sector.".into(),
            "Repeated sectors within an instruction are counted once, regardless of read or write operation.".into(),
            "No cache hits, write combining, replay, partitioning, or hardware-specific sector promotion are modeled.".into(),
        ],
        instructions,
        aggregate: AggregateMetrics { useful_bytes: useful, transferred_bytes: transferred, transactions,
            sector_utilization: if transferred == 0 { 0.0 } else { useful as f64 / transferred as f64 } },
    })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    Contiguous,
    Strided,
    Misaligned,
    Gather,
}

pub fn synthetic(pattern: Pattern, warp_width: u32, width: u32) -> Trace {
    let addresses: Vec<u64> = (0..warp_width)
        .map(|lane| match pattern {
            Pattern::Contiguous => u64::from(lane) * u64::from(width),
            Pattern::Strided => u64::from(lane) * u64::from(width) * 4,
            Pattern::Misaligned => 4 + u64::from(lane) * u64::from(width),
            Pattern::Gather => u64::from((lane * 13) % warp_width) * u64::from(width),
        })
        .collect();
    Trace {
        version: 1,
        instructions: vec![Instruction {
            operation: Operation::Read,
            lanes: addresses
                .into_iter()
                .map(|address| LaneAccess {
                    address,
                    width,
                    active: true,
                })
                .collect(),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            warp_width: 32,
            sector_size: 32,
            policy: AccessPolicy::PerInstruction,
        }
    }

    #[test]
    fn expected_sector_counts_for_standard_patterns_and_mask() {
        let aligned = analyze(&synthetic(Pattern::Contiguous, 32, 4), config()).unwrap();
        assert_eq!(aligned.aggregate.transactions, 4);
        assert_eq!(aligned.aggregate.sector_utilization, 1.0);
        let strided = analyze(&synthetic(Pattern::Strided, 32, 4), config()).unwrap();
        assert_eq!(strided.aggregate.transactions, 16);
        let mut masked = synthetic(Pattern::Contiguous, 32, 4);
        for lane in masked.instructions[0].lanes.iter_mut().skip(16) {
            lane.active = false;
        }
        let masked = analyze(&masked, config()).unwrap();
        assert_eq!(masked.aggregate.transactions, 2);
        assert_eq!(masked.aggregate.useful_bytes, 64);
    }

    #[test]
    fn cross_sector_access_and_geometry_validation() {
        let trace = Trace {
            version: 1,
            instructions: vec![Instruction {
                operation: Operation::Write,
                lanes: vec![LaneAccess {
                    address: 31,
                    width: 2,
                    active: true,
                }],
            }],
        };
        assert_eq!(analyze(&trace, config()).unwrap().aggregate.transactions, 2);
        let invalid = Config {
            warp_width: 129,
            ..config()
        };
        assert_eq!(analyze(&trace, invalid), Err(AnalyzeError::InvalidGeometry));
    }
}
