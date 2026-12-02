//! Fixed-seed policy sweep benchmark.

use crate::workload::{generate, GeneratorConfig, Scenario};
use crate::{Config, Policy, Report, Simulator, FORMAT_VERSION};
use serde::{Deserialize, Serialize};
use std::io::Write;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SweepConfig {
    pub version: u32,
    pub seed: u64,
    pub records: usize,
    pub bytes_per_ingest: u64,
    pub size_ratios: Vec<f64>,
    pub throughputs: Vec<u64>,
}

impl Default for SweepConfig {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            seed: 325,
            records: 1_000,
            bytes_per_ingest: 4 * 1024 * 1024,
            size_ratios: vec![4.0, 10.0],
            throughputs: vec![16 * 1024 * 1024, 64 * 1024 * 1024],
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SweepRow {
    pub version: u32,
    pub scenario: Scenario,
    pub policy: Policy,
    pub size_ratio: f64,
    pub compaction_bytes_per_tick: u64,
    pub report: Report,
}

/// Evaluate both policies over the standard steady, burst, and delete-heavy
/// scenarios for every supplied ratio and throughput combination.
pub fn run(config: &SweepConfig) -> Result<Vec<SweepRow>, String> {
    if config.version != FORMAT_VERSION {
        return Err(format!("unsupported sweep version {}", config.version));
    }
    if config.records == 0 || config.bytes_per_ingest == 0 {
        return Err("records and bytes_per_ingest must be positive".into());
    }
    if config.size_ratios.is_empty() || config.throughputs.is_empty() {
        return Err("sweep ratios and throughputs must not be empty".into());
    }
    let scenarios = [
        Scenario::SteadyIngest,
        Scenario::Bursts,
        Scenario::DeletionHeavy,
    ];
    let policies = [Policy::Leveled, Policy::Tiered];
    let mut rows = Vec::new();
    for scenario in scenarios {
        let records = generate(&GeneratorConfig {
            version: FORMAT_VERSION,
            seed: config.seed,
            scenario,
            records: config.records,
            bytes_per_ingest: config.bytes_per_ingest,
            query_every: 4,
        })?;
        for policy in policies {
            for &size_ratio in &config.size_ratios {
                for &throughput in &config.throughputs {
                    let mut simulator = Simulator::new(Config {
                        version: FORMAT_VERSION,
                        policy,
                        size_ratio,
                        compaction_bytes_per_tick: throughput,
                        ..Config::default()
                    })?;
                    for record in &records {
                        simulator.apply(record)?;
                    }
                    rows.push(SweepRow {
                        version: FORMAT_VERSION,
                        scenario,
                        policy,
                        size_ratio,
                        compaction_bytes_per_tick: throughput,
                        report: simulator.report(),
                    });
                }
            }
        }
    }
    Ok(rows)
}

pub fn write_jsonl<W: Write>(writer: &mut W, rows: &[SweepRow]) -> Result<(), String> {
    for row in rows {
        if row.version != FORMAT_VERSION || row.report.version != FORMAT_VERSION {
            return Err("cannot write unsupported sweep/report version".into());
        }
        serde_json::to_writer(&mut *writer, row).map_err(|error| error.to_string())?;
        writer.write_all(b"\n").map_err(|error| error.to_string())?;
    }
    Ok(())
}
