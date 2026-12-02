use replica_quorum_planner::{
    simulate, Cluster, FaultState, Operation, OperationKind, Outcome, Policy, MAX_OPERATIONS,
};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};

const MAX_LINE: usize = 1_048_576;
const MAX_INPUT_LINES: usize = 4096;

#[derive(Deserialize)]
struct Input {
    cluster: Cluster,
    policies: Vec<Policy>,
    #[serde(default)]
    fault: FaultState,
    operations: Option<Vec<Operation>>,
    workload: Option<Workload>,
    #[serde(default)]
    id: String,
}
#[derive(Deserialize)]
struct Workload {
    seed: u64,
    count: usize,
    #[serde(default = "default_read_percent")]
    read_percent: u8,
    #[serde(default)]
    key_count: u32,
}
fn default_read_percent() -> u8 {
    80
}

#[derive(Serialize)]
struct Report {
    id: String,
    policy: Policy,
    feasible: bool,
    explanation: String,
    operation_count: usize,
    consistency_outcomes: Consistency,
    availability: f64,
    latency_ms: Quantiles,
    repair_traffic_replicas: usize,
}
#[derive(Serialize)]
struct Consistency {
    completed: usize,
    unavailable: usize,
}
#[derive(Serialize)]
struct Quantiles {
    p50: u64,
    p95: u64,
    p99: u64,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("replica-quorum-planner: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    let mut lines = 0usize;
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        lines += 1;
        if lines > MAX_INPUT_LINES {
            return Err(format!("input exceeds {MAX_INPUT_LINES} JSONL records"));
        }
        if line.len() > MAX_LINE {
            return Err(format!("JSONL record exceeds {MAX_LINE} bytes"));
        }
        let input: Input =
            serde_json::from_str(&line).map_err(|e| format!("record {lines}: {e}"))?;
        input
            .cluster
            .validate()
            .map_err(|e| format!("record {lines}: {e}"))?;
        let ops = match (input.operations, input.workload) {
            (Some(ops), None) => ops,
            (None, Some(w)) => generate(w)?,
            (None, None) => return Err(format!("record {lines}: provide operations or workload")),
            _ => {
                return Err(format!(
                    "record {lines}: provide either operations or workload, not both"
                ))
            }
        };
        if ops.len() > MAX_OPERATIONS {
            return Err(format!(
                "record {lines}: operation count exceeds {MAX_OPERATIONS}"
            ));
        }
        for op in &ops {
            op.validate().map_err(|e| format!("record {lines}: {e}"))?;
        }
        if input.policies.is_empty() {
            return Err(format!("record {lines}: at least one policy is required"));
        }
        for policy in input.policies {
            let (feasible, explanation, results) =
                match policy.validate(input.cluster.replicas.len()) {
                    Ok(()) => match simulate(&input.cluster, &policy, &ops, &input.fault) {
                        Ok(r) => (true, "policy simulated successfully".to_owned(), Some(r)),
                        Err(e) => (false, e, None),
                    },
                    Err(e) => (false, e, None),
                };
            let report = summarize(input.id.clone(), policy, feasible, explanation, results);
            serde_json::to_writer(&mut stdout, &report).map_err(|e| e.to_string())?;
            stdout.write_all(b"\n").map_err(|e| e.to_string())?;
        }
    }
    stdout.flush().map_err(|e| e.to_string())
}
fn summarize(
    id: String,
    policy: Policy,
    feasible: bool,
    explanation: String,
    results: Option<Vec<replica_quorum_planner::OperationResult>>,
) -> Report {
    let mut latencies = Vec::new();
    let mut completed = 0;
    let mut unavailable = 0;
    let mut repair = 0;
    if let Some(rows) = results {
        for row in rows {
            if matches!(row.outcome, Outcome::Completed) {
                completed += 1;
                latencies.push(row.latency_ms);
            } else {
                unavailable += 1;
            }
            repair += row.repair_replicas;
        }
    }
    latencies.sort_unstable();
    let q = Quantiles {
        p50: percentile(&latencies, 50),
        p95: percentile(&latencies, 95),
        p99: percentile(&latencies, 99),
    };
    let count = completed + unavailable;
    Report {
        id,
        policy,
        feasible,
        explanation,
        operation_count: count,
        consistency_outcomes: Consistency {
            completed,
            unavailable,
        },
        availability: if count == 0 {
            0.0
        } else {
            completed as f64 / count as f64
        },
        latency_ms: q,
        repair_traffic_replicas: repair,
    }
}
fn percentile(sorted: &[u64], p: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted[((sorted.len() - 1) * p).div_ceil(100)]
}
fn generate(w: Workload) -> Result<Vec<Operation>, String> {
    if w.count > MAX_OPERATIONS {
        return Err(format!("workload count exceeds {MAX_OPERATIONS}"));
    }
    if w.read_percent > 100 {
        return Err("read_percent must be within 0..=100".into());
    }
    let keys = w.key_count.max(1);
    let mut state = if w.seed == 0 {
        0x9e3779b97f4a7c15
    } else {
        w.seed
    };
    let mut out = Vec::with_capacity(w.count);
    for i in 0..w.count {
        let a = next(&mut state);
        let b = next(&mut state);
        let kind = if (a % 100) < u64::from(w.read_percent) {
            OperationKind::Read
        } else {
            OperationKind::Write
        };
        out.push(Operation {
            kind,
            key: format!("key-{}", b % u64::from(keys)),
            value_version: (i as u64) + 1,
        });
    }
    Ok(out)
}
fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}
