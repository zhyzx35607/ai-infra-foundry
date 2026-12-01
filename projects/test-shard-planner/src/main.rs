use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};
use test_shard_planner::{
    HistoricalDurations, Inventory, PlanReport, PlanRequest, PlannerConfig, TestCase,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CliRecord {
    version: u32,
    inventory: Inventory,
    history: HistoricalDurations,
    config: PlannerConfig,
}
#[derive(Serialize)]
struct OutputRecord {
    version: u32,
    report: PlanReport,
}
#[derive(Serialize)]
struct ComparisonRecord {
    version: u32,
    seed: u64,
    tests: usize,
    shards: usize,
    planner_makespan_ms: u64,
    round_robin_makespan_ms: u64,
    improved_or_matched: bool,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("test-shard-planner: {error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str).unwrap_or("plan") {
        "plan" => replay(io::stdin().lock(), io::stdout().lock()),
        "generate" | "compare" => {
            let seed = parse_arg(&args, "--seed", 1_u64)?;
            let count = parse_arg(&args, "--count", 100_usize)?;
            let shards = parse_arg(&args, "--shards", 8_usize)?;
            if count == 0 || shards == 0 {
                return Err("--count and --shards must be positive".into());
            }
            let record = synthetic(seed, count, shards);
            if args[0] == "generate" {
                serde_json::to_writer(io::stdout().lock(), &record)
                    .map_err(|error| error.to_string())?;
                writeln!(io::stdout().lock()).map_err(|error| error.to_string())?;
            } else {
                compare(record, seed, io::stdout().lock())?;
            }
            Ok(())
        }
        command => Err(format!(
            "unknown command {command}; expected plan, generate, or compare"
        )),
    }
}
fn parse_arg<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> Result<T, String> {
    match args.iter().position(|arg| arg == name) {
        Some(index) => args
            .get(index + 1)
            .ok_or_else(|| format!("{name} requires a value"))?
            .parse()
            .map_err(|_| format!("invalid value for {name}")),
        None => Ok(default),
    }
}
fn replay<R: BufRead, W: Write>(reader: R, mut writer: W) -> Result<(), String> {
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let record: CliRecord =
            serde_json::from_str(&line).map_err(|error| format!("line {}: {error}", index + 1))?;
        let report = PlanRequest {
            version: record.version,
            inventory: record.inventory,
            history: record.history,
            config: record.config,
        }
        .plan()
        .map_err(|error| format!("line {}: {error}", index + 1))?;
        serde_json::to_writer(&mut writer, &OutputRecord { version: 1, report })
            .map_err(|error| error.to_string())?;
        writeln!(writer).map_err(|error| error.to_string())?;
    }
    Ok(())
}
fn synthetic(seed: u64, count: usize, shards: usize) -> CliRecord {
    let mut state = seed;
    let mut durations_ms = std::collections::BTreeMap::new();
    let tests: Vec<TestCase> = (0..count)
        .map(|index| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let duration = if index % 10 == 0 {
                500 + ((state >> 32) % 500)
            } else {
                1 + ((state >> 32) % 25)
            };
            let id = format!("test-{index:05}");
            durations_ms.insert(id.clone(), duration);
            TestCase {
                id,
                setup_key: Some(format!("suite-{}", index % 7)),
                setup_cost_ms: 12,
                affinity: None,
            }
        })
        .collect();
    CliRecord {
        version: 1,
        inventory: Inventory { tests },
        history: HistoricalDurations { durations_ms },
        config: PlannerConfig {
            shard_count: shards,
            fallback_duration_ms: 10,
            improvement_passes: 8,
        },
    }
}
fn compare<W: Write>(record: CliRecord, seed: u64, mut writer: W) -> Result<(), String> {
    let report = PlanRequest {
        version: record.version,
        inventory: record.inventory.clone(),
        history: record.history.clone(),
        config: record.config.clone(),
    }
    .plan()?;
    let mut loads = vec![0_u64; record.config.shard_count];
    let mut keys = vec![std::collections::BTreeSet::new(); record.config.shard_count];
    for (index, test) in record.inventory.tests.iter().enumerate() {
        let shard = index % loads.len();
        loads[shard] = loads[shard].saturating_add(
            *record
                .history
                .durations_ms
                .get(&test.id)
                .unwrap_or(&record.config.fallback_duration_ms),
        );
        if let Some(key) = &test.setup_key {
            if keys[shard].insert(key.clone()) {
                loads[shard] = loads[shard].saturating_add(test.setup_cost_ms);
            }
        }
    }
    let baseline = loads.into_iter().max().unwrap_or(0);
    let result = ComparisonRecord {
        version: 1,
        seed,
        tests: record.inventory.tests.len(),
        shards: record.config.shard_count,
        planner_makespan_ms: report.makespan_ms,
        round_robin_makespan_ms: baseline,
        improved_or_matched: report.makespan_ms <= baseline,
    };
    serde_json::to_writer(&mut writer, &result).map_err(|error| error.to_string())?;
    writeln!(writer).map_err(|error| error.to_string())?;
    if !result.improved_or_matched {
        return Err("planner makespan exceeded round-robin baseline".into());
    }
    Ok(())
}
