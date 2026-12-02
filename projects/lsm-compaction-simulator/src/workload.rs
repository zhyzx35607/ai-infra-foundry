//! Deterministic workload generation and JSONL encoding.

use crate::{Operation, WorkloadRecord, FORMAT_VERSION};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scenario {
    SteadyIngest,
    Bursts,
    DeletionHeavy,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratorConfig {
    pub version: u32,
    pub seed: u64,
    pub scenario: Scenario,
    pub records: usize,
    pub bytes_per_ingest: u64,
    pub query_every: usize,
}

impl Default for GeneratorConfig {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            seed: 1,
            scenario: Scenario::SteadyIngest,
            records: 1_000,
            bytes_per_ingest: 4 * 1024 * 1024,
            query_every: 4,
        }
    }
}

/// Generate a reproducible sequence of ingest, query, and clock-advance records.
/// The PRNG is specified here rather than delegated to a crate so output remains
/// stable across dependency upgrades.
pub fn generate(config: &GeneratorConfig) -> Result<Vec<WorkloadRecord>, String> {
    if config.version != FORMAT_VERSION {
        return Err(format!("unsupported generator version {}", config.version));
    }
    if config.records == 0 || config.bytes_per_ingest == 0 {
        return Err("records and bytes_per_ingest must be positive".into());
    }
    let mut random = SplitMix64(config.seed);
    let query_count = if config.query_every == 0 {
        0
    } else {
        config.records.div_ceil(config.query_every)
    };
    let mut output = Vec::with_capacity(config.records.saturating_add(query_count));
    let mut tick = 0_u64;
    for index in 0..config.records {
        let base = config.bytes_per_ingest;
        let (bytes, tombstones, delay) = match config.scenario {
            Scenario::SteadyIngest => (base, 0, 1),
            Scenario::Bursts => {
                let in_burst = (index / 16) % 2 == 0;
                (
                    if in_burst {
                        base.saturating_mul(4)
                    } else {
                        base / 4
                    },
                    0,
                    if in_burst { 0 } else { 2 },
                )
            }
            Scenario::DeletionHeavy => {
                let bytes = base.saturating_add(random.below(base.max(1)));
                let tombstones = bytes.saturating_mul(60) / 100;
                (bytes, tombstones, 1)
            }
        };
        tick = tick.saturating_add(delay);
        let min_key = random.below(1_000_000);
        output.push(WorkloadRecord {
            version: FORMAT_VERSION,
            tick,
            operation: Operation::Ingest {
                bytes,
                tombstone_bytes: tombstones,
                min_key,
                max_key: min_key.saturating_add(10_000),
            },
        });
        if config.query_every > 0 && index % config.query_every == 0 {
            output.push(WorkloadRecord {
                version: FORMAT_VERSION,
                tick,
                operation: Operation::Query {
                    key: random.below(1_010_000),
                },
            });
        }
    }
    Ok(output)
}

pub fn write_jsonl<W: Write>(writer: &mut W, records: &[WorkloadRecord]) -> Result<(), String> {
    for record in records {
        if record.version != FORMAT_VERSION {
            return Err(format!("unsupported workload version {}", record.version));
        }
        serde_json::to_writer(&mut *writer, record).map_err(|error| error.to_string())?;
        writer.write_all(b"\n").map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn read_jsonl<R: BufRead>(reader: R) -> Result<Vec<WorkloadRecord>, String> {
    let mut records = Vec::new();
    let mut previous_tick = 0;
    for (line_number, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let record: WorkloadRecord = serde_json::from_str(&line).map_err(|error| {
            format!("invalid JSONL record on line {}: {error}", line_number + 1)
        })?;
        if record.version != FORMAT_VERSION {
            return Err(format!(
                "unsupported workload version {} on line {}",
                record.version,
                line_number + 1
            ));
        }
        if !records.is_empty() && record.tick < previous_tick {
            return Err(format!(
                "workload ticks decrease on line {}",
                line_number + 1
            ));
        }
        previous_tick = record.tick;
        records.push(record);
    }
    Ok(records)
}

struct SplitMix64(u64);
impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            0
        } else {
            self.next() % bound
        }
    }
}
