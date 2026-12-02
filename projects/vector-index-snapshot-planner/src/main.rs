use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

const MAX_INPUT_BYTES: usize = 1_048_576;
const MAX_VECTORS: u64 = 1_000_000_000;
const MAX_SEGMENTS: usize = 10_000;

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Workload {
    base_vectors: u64,
    vector_bytes: u64,
    query_rate_per_second: f64,
    queries_per_second_per_segment: f64,
    update_batches: Vec<Batch>,
    policy: Policy,
    memory_cap_bytes: u64,
    retained_generations: u32,
}
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Batch {
    at_seconds: u64,
    upserts: u64,
    tombstones: u64,
}
#[derive(Debug, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Policy {
    Periodic { interval_seconds: u64 },
    SizeTriggered { max_delta_vectors: u64 },
    QueryAmplificationTriggered { max_amplification: f64 },
}
#[derive(Debug, Serialize)]
struct Report {
    manifest: VersionedManifest,
    updates: UpdateAccounting,
    scenarios: Vec<Scenario>,
    recommendation: String,
}
#[derive(Debug, Serialize)]
struct VersionedManifest {
    version: u64,
    base: BaseSnapshot,
    deltas: Vec<DeltaSegment>,
}
#[derive(Debug, Serialize)]
struct BaseSnapshot {
    generation: u64,
    vectors: u64,
    vector_bytes: u64,
}
#[derive(Debug, Serialize)]
struct DeltaSegment {
    version: u64,
    at_seconds: u64,
    upserts: u64,
    tombstones: Vec<Tombstone>,
}
#[derive(Debug, Serialize)]
struct Tombstone {
    count: u64,
}
#[derive(Debug, Serialize)]
struct UpdateAccounting {
    upserts: u64,
    tombstones: u64,
    segments: usize,
    live_vectors_upper_bound: u64,
}
#[derive(Debug, Serialize)]
struct Scenario {
    policy: String,
    merge_times_seconds: Vec<u64>,
    peak_memory_bytes: u64,
    query_amplification: f64,
    merge_work_vector_bytes: u64,
    feasible: bool,
    failures: Vec<String>,
}
#[derive(Debug, Serialize)]
struct Output {
    report: Report,
}

fn checked_add(a: u64, b: u64) -> Result<u64, String> {
    a.checked_add(b)
        .ok_or_else(|| "integer overflow in accounting".into())
}
fn checked_mul(a: u64, b: u64) -> Result<u64, String> {
    a.checked_mul(b)
        .ok_or_else(|| "integer overflow in memory/cost estimate".into())
}
fn validate(w: &Workload) -> Result<(), String> {
    if w.base_vectors > MAX_VECTORS {
        return Err("base_vectors exceeds hard limit".into());
    }
    if w.vector_bytes == 0 || w.vector_bytes > 1_048_576 {
        return Err("vector_bytes must be in 1..=1048576".into());
    }
    if !w.query_rate_per_second.is_finite()
        || w.query_rate_per_second < 0.0
        || !w.queries_per_second_per_segment.is_finite()
        || w.queries_per_second_per_segment <= 0.0
    {
        return Err("query rates must be finite; query capacity must be positive".into());
    }
    if w.update_batches.len() > MAX_SEGMENTS {
        return Err("too many update batches".into());
    }
    if w.memory_cap_bytes == 0 || w.retained_generations == 0 || w.retained_generations > 100 {
        return Err(
            "memory cap and retained_generations must be positive; generations <= 100".into(),
        );
    }
    let mut prev = 0;
    for b in &w.update_batches {
        if b.at_seconds < prev {
            return Err("update batches must be ordered by at_seconds".into());
        }
        prev = b.at_seconds;
        if b.upserts > MAX_VECTORS || b.tombstones > MAX_VECTORS {
            return Err("batch count exceeds hard limit".into());
        }
    }
    match w.policy {
        Policy::Periodic {
            interval_seconds: 0,
        } => return Err("periodic interval must be positive".into()),
        Policy::SizeTriggered {
            max_delta_vectors: 0,
        } => return Err("size threshold must be positive".into()),
        Policy::QueryAmplificationTriggered { max_amplification }
            if !max_amplification.is_finite() || max_amplification < 1.0 =>
        {
            return Err("max_amplification must be finite and >= 1".into())
        }
        _ => {}
    }
    Ok(())
}
fn scenario(
    name: &str,
    times: Vec<u64>,
    w: &Workload,
    upserts: u64,
    tombstones: u64,
) -> Result<Scenario, String> {
    let mut final_live = w
        .base_vectors
        .checked_add(upserts)
        .ok_or("vector count overflow")?;
    final_live = final_live.saturating_sub(tombstones.min(final_live));
    let segments = 1u64
        .checked_add(w.update_batches.len() as u64)
        .ok_or("segment overflow")?;
    let merged_batches = times.len();
    let fanout = if times.is_empty() {
        segments
    } else {
        segments.saturating_sub(merged_batches as u64).max(1)
    };
    let stale = tombstones as f64 / (w.base_vectors.saturating_add(upserts).max(1) as f64);
    let amplification = fanout as f64 * (1.0 + stale);
    let retained = checked_mul(
        checked_mul(final_live, w.vector_bytes)?,
        w.retained_generations as u64,
    )?;
    let delta = checked_mul(checked_add(upserts, tombstones)?, w.vector_bytes)?;
    let peak = checked_add(retained, delta)?;
    let cost = checked_mul(checked_add(w.base_vectors, upserts)?, w.vector_bytes)?;
    let mut failures = Vec::new();
    if peak > w.memory_cap_bytes {
        failures.push(format!(
            "peak memory {peak} exceeds cap {}",
            w.memory_cap_bytes
        ));
    }
    Ok(Scenario {
        policy: name.into(),
        merge_times_seconds: times,
        peak_memory_bytes: peak,
        query_amplification: amplification,
        merge_work_vector_bytes: cost,
        feasible: failures.is_empty(),
        failures,
    })
}
fn plan(w: Workload) -> Result<Output, String> {
    validate(&w)?;
    let mut upserts = 0;
    let mut tombstones = 0;
    let mut end = 0;
    for b in &w.update_batches {
        upserts = checked_add(upserts, b.upserts)?;
        tombstones = checked_add(tombstones, b.tombstones)?;
        end = b.at_seconds;
    }
    let (periodic_interval, size_threshold, amp_threshold) = match w.policy {
        Policy::Periodic { interval_seconds } => (interval_seconds, MAX_VECTORS, f64::INFINITY),
        Policy::SizeTriggered { max_delta_vectors } => {
            (end.max(1), max_delta_vectors, f64::INFINITY)
        }
        Policy::QueryAmplificationTriggered { max_amplification } => {
            (end.max(1), MAX_VECTORS, max_amplification)
        }
    };
    let periodic: Vec<u64> = if periodic_interval <= end {
        (periodic_interval..=end)
            .step_by(periodic_interval as usize)
            .collect()
    } else {
        Vec::new()
    };
    let size_times = {
        let mut sum = 0;
        let mut v = Vec::new();
        for b in &w.update_batches {
            sum = checked_add(sum, checked_add(b.upserts, b.tombstones)?)?;
            if sum >= size_threshold {
                v.push(b.at_seconds);
                sum = 0
            }
        }
        v
    };
    let amp_times = {
        let mut v = Vec::new();
        let mut seg = 1usize;
        for b in &w.update_batches {
            seg += 1;
            if seg as f64 > amp_threshold {
                v.push(b.at_seconds);
                seg = 1
            }
        }
        v
    };
    let mut scenarios = vec![
        scenario("periodic", periodic, &w, upserts, tombstones)?,
        scenario("size_triggered", size_times, &w, upserts, tombstones)?,
        scenario(
            "query_amplification_triggered",
            amp_times,
            &w,
            upserts,
            tombstones,
        )?,
    ];
    let selected = match w.policy {
        Policy::Periodic { .. } => "periodic",
        Policy::SizeTriggered { .. } => "size_triggered",
        Policy::QueryAmplificationTriggered { .. } => "query_amplification_triggered",
    }
    .to_string();
    let rec = if scenarios
        .iter()
        .find(|s| s.policy == selected)
        .is_some_and(|s| s.feasible)
    {
        selected
    } else {
        "no_feasible_policy".into()
    };
    scenarios.shrink_to_fit();
    let deltas = w
        .update_batches
        .iter()
        .enumerate()
        .map(|(i, b)| DeltaSegment {
            version: i as u64 + 2,
            at_seconds: b.at_seconds,
            upserts: b.upserts,
            tombstones: vec![Tombstone {
                count: b.tombstones,
            }],
        })
        .collect();
    let manifest = VersionedManifest {
        version: w.update_batches.len() as u64 + 1,
        base: BaseSnapshot {
            generation: 1,
            vectors: w.base_vectors,
            vector_bytes: w.vector_bytes,
        },
        deltas,
    };
    Ok(Output {
        report: Report {
            manifest,
            updates: UpdateAccounting {
                upserts,
                tombstones,
                segments: 1 + w.update_batches.len(),
                live_vectors_upper_bound: w
                    .base_vectors
                    .saturating_add(upserts)
                    .saturating_sub(tombstones),
            },
            scenarios,
            recommendation: rec,
        },
    })
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    let mut input = Vec::new();
    if args.len() > 2 {
        return Err("usage: vector-index-snapshot-planner [input.json]".into());
    }
    if let Some(path) = args.get(1) {
        input = fs::read(path).map_err(|e| e.to_string())?
    } else {
        io::stdin()
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut input)
            .map_err(|e| e.to_string())?;
    }
    if input.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 1 MiB limit".into());
    }
    let w: Workload = serde_json::from_slice(&input).map_err(|e| format!("invalid input: {e}"))?;
    let out = plan(w)?;
    println!(
        "{}",
        serde_json::to_string(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workload() -> Workload {
        Workload {
            base_vectors: 100,
            vector_bytes: 16,
            query_rate_per_second: 5.0,
            queries_per_second_per_segment: 100.0,
            update_batches: vec![
                Batch {
                    at_seconds: 10,
                    upserts: 20,
                    tombstones: 5,
                },
                Batch {
                    at_seconds: 20,
                    upserts: 10,
                    tombstones: 2,
                },
            ],
            policy: Policy::SizeTriggered {
                max_delta_vectors: 20,
            },
            memory_cap_bytes: 10000,
            retained_generations: 2,
        }
    }
    #[test]
    fn accounting_and_hard_memory_cap() {
        let mut w = workload();
        let out = plan(w.clone()).unwrap();
        assert_eq!(out.report.updates.upserts, 30);
        assert_eq!(out.report.updates.tombstones, 7);
        assert_eq!(out.report.updates.segments, 3);
        assert!(out.report.scenarios.iter().all(|s| s.feasible));
        w.memory_cap_bytes = 100;
        let out = plan(w).unwrap();
        assert_eq!(out.report.recommendation, "no_feasible_policy");
        assert!(out.report.scenarios.iter().all(|s| !s.failures.is_empty()));
    }
    #[test]
    fn output_encoding_is_deterministic() {
        let a = serde_json::to_vec(&plan(workload()).unwrap()).unwrap();
        let b = serde_json::to_vec(&plan(workload()).unwrap()).unwrap();
        assert_eq!(a, b);
    }
}
