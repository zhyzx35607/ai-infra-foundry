use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::fmt;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Latency {
    Fixed { ticks: u64 },
    Uniform { min: u64, max: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario {
    #[serde(default = "version")]
    pub version: u32,
    pub operations: u64,
    pub seed: u64,
    pub queue_depth: usize,
    pub submit_batch: usize,
    pub poll_batch: usize,
    pub poll_interval: u64,
    pub workload: Workload,
    pub read_latency: Latency,
    pub write_latency: Latency,
    pub mixed_latency: Latency,
}

fn version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub read: u32,
    pub write: u32,
    pub mixed: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultMetrics {
    pub seed: u64,
    pub operations: u64,
    pub completed: u64,
    pub queue_depth: usize,
    pub submit_batch: usize,
    pub poll_batch: usize,
    pub poll_interval: u64,
    pub elapsed_ticks: u64,
    pub throughput_ops_per_tick: f64,
    pub max_submission_occupancy: usize,
    pub max_completion_occupancy: usize,
    pub max_overflow_occupancy: usize,
    pub mean_submission_occupancy: f64,
    pub mean_completion_occupancy: f64,
    pub blocked_submissions: u64,
    pub overflow_events: u64,
    pub mean_latency_ticks: f64,
    pub p50_latency_ticks: u64,
    pub p95_latency_ticks: u64,
    pub p99_latency_ticks: u64,
    pub completion_batches: u64,
    pub mean_completion_batch: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepComparison {
    pub baseline_queue_depth: usize,
    pub queue_depth: usize,
    pub throughput_delta_ops_per_tick: f64,
    pub throughput_ratio: f64,
    pub p95_latency_delta_ticks: f64,
    pub blocked_submissions_delta: f64,
    pub overflow_events_delta: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepReport {
    pub baseline_queue_depth: usize,
    pub results: Vec<ResultMetrics>,
    pub comparisons: Vec<SweepComparison>,
}

#[derive(Debug, Clone)]
pub struct SimError(pub String);

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SimError {}

// SplitMix64 gives each seed a stable stream, including seed zero.
#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn range_inclusive(&mut self, min: u64, max: u64) -> u64 {
        let width = u128::from(max) - u128::from(min) + 1;
        let offset = (u128::from(self.next()) % width) as u64;
        min + offset
    }
}

#[derive(Debug, Clone, Copy)]
struct Completion {
    id: u64,
    submitted_at: u64,
}

impl Scenario {
    pub fn validate(&self) -> Result<(), SimError> {
        if self.version != 1 {
            return Err(SimError("version must be 1".into()));
        }
        if self.operations == 0
            || self.queue_depth == 0
            || self.submit_batch == 0
            || self.poll_batch == 0
            || self.poll_interval == 0
        {
            return Err(SimError(
                "operations, queue_depth, batches, and poll_interval must be positive".into(),
            ));
        }

        let total_weight = u64::from(self.workload.read)
            + u64::from(self.workload.write)
            + u64::from(self.workload.mixed);
        if total_weight == 0 {
            return Err(SimError(
                "workload weights must sum to a positive value".into(),
            ));
        }

        for latency in [&self.read_latency, &self.write_latency, &self.mixed_latency] {
            if let Latency::Uniform { min, max } = latency {
                if min > max {
                    return Err(SimError("latency minimum exceeds maximum".into()));
                }
            }
        }
        Ok(())
    }
}

fn sample(latency: &Latency, rng: &mut Rng) -> u64 {
    match *latency {
        Latency::Fixed { ticks } => ticks,
        Latency::Uniform { min, max } => rng.range_inclusive(min, max),
    }
    .max(1)
}

fn checked_add(left: u64, right: u64, what: &str) -> Result<u64, SimError> {
    left.checked_add(right)
        .ok_or_else(|| SimError(format!("{what} exceeds the supported tick range")))
}

fn add_blocked(blocked: &mut u64, batch: usize, attempts: u64) -> Result<(), SimError> {
    let amount = u64::try_from(batch)
        .ok()
        .and_then(|batch| batch.checked_mul(attempts))
        .ok_or_else(|| SimError("blocked submission count exceeds u64".into()))?;
    *blocked = blocked
        .checked_add(amount)
        .ok_or_else(|| SimError("blocked submission count exceeds u64".into()))?;
    Ok(())
}

fn accumulate_area(area: &mut u128, occupancy: usize, ticks: u64) -> Result<(), SimError> {
    let amount = (occupancy as u128)
        .checked_mul(u128::from(ticks))
        .ok_or_else(|| SimError("queue occupancy area exceeds the supported range".into()))?;
    *area = area
        .checked_add(amount)
        .ok_or_else(|| SimError("queue occupancy area exceeds the supported range".into()))?;
    Ok(())
}

fn next_poll_after(now: u64, interval: u64) -> Result<u64, SimError> {
    let remainder = now % interval;
    let ticks = if remainder == 0 {
        interval
    } else {
        interval - remainder
    };
    checked_add(now, ticks, "poll time")
}

fn add_latency(latencies: &mut Vec<u64>, submitted_at: u64, now: u64) {
    latencies.push(now.saturating_sub(submitted_at));
}

fn quantile_nearest_rank(sorted: &[u64], percentile: u128) -> u64 {
    let count = sorted.len() as u128;
    let rank = (count * percentile).div_ceil(100).max(1);
    sorted[(rank - 1) as usize]
}

pub fn simulate(scenario: &Scenario) -> Result<ResultMetrics, SimError> {
    scenario.validate()?;

    let mut rng = Rng(scenario.seed);
    // Entries remain here until a CQE can be placed in the bounded CQ. Requests
    // blocked by a full CQ move to a bounded overflow FIFO but keep their slot.
    let mut scheduled: BinaryHeap<Reverse<(u64, u64, u64)>> = BinaryHeap::new();
    let mut overflow: VecDeque<Completion> = VecDeque::new();
    let mut cq: VecDeque<Completion> = VecDeque::new();
    let mut latencies = Vec::with_capacity(scenario.operations.min(1_000_000) as usize);

    let total_weight = u64::from(scenario.workload.read)
        + u64::from(scenario.workload.write)
        + u64::from(scenario.workload.mixed);
    let read_boundary = u64::from(scenario.workload.read);
    let write_boundary = read_boundary + u64::from(scenario.workload.write);

    let mut submitted = 0u64;
    let mut completed = 0u64;
    let mut blocked_submissions = 0u64;
    let mut overflow_events = 0u64;
    let mut max_submission_occupancy = 0usize;
    let mut max_completion_occupancy = 0usize;
    let mut max_overflow_occupancy = 0usize;
    let mut submission_area = 0u128;
    let mut completion_area = 0u128;
    let mut completion_batches = 0u64;
    let mut completion_batch_items = 0u64;
    let mut now = 0u64;

    loop {
        while scheduled
            .peek()
            .is_some_and(|Reverse((ready_at, _, _))| *ready_at <= now)
        {
            let Reverse((_, id, submitted_at)) = scheduled
                .pop()
                .expect("peeked scheduled completion must exist");
            if cq.len() < scenario.queue_depth {
                cq.push_back(Completion { id, submitted_at });
            } else {
                overflow.push_back(Completion { id, submitted_at });
                overflow_events = overflow_events
                    .checked_add(1)
                    .ok_or_else(|| SimError("overflow event count exceeds u64".into()))?;
            }
        }
        max_completion_occupancy = max_completion_occupancy.max(cq.len());
        max_overflow_occupancy = max_overflow_occupancy.max(overflow.len());

        if now.is_multiple_of(scenario.poll_interval) && !cq.is_empty() {
            let batch_size = scenario.poll_batch.min(cq.len());
            completion_batches = completion_batches
                .checked_add(1)
                .ok_or_else(|| SimError("completion batch count exceeds u64".into()))?;
            completion_batch_items = completion_batch_items
                .checked_add(batch_size as u64)
                .ok_or_else(|| SimError("polled completion count exceeds u64".into()))?;
            for _ in 0..batch_size {
                let completion = cq.pop_front().expect("batch is bounded by CQ length");
                let _completion_id = completion.id;
                add_latency(&mut latencies, completion.submitted_at, now);
                completed += 1;
            }
        }

        while cq.len() < scenario.queue_depth {
            let Some(completion) = overflow.pop_front() else {
                break;
            };
            cq.push_back(completion);
        }
        max_completion_occupancy = max_completion_occupancy.max(cq.len());
        max_overflow_occupancy = max_overflow_occupancy.max(overflow.len());

        let active = scheduled.len() + overflow.len();
        if submitted < scenario.operations {
            let remaining = scenario.operations - submitted;
            let offered = scenario
                .submit_batch
                .min(remaining.min(usize::MAX as u64) as usize);
            let accepted = offered.min(scenario.queue_depth.saturating_sub(active));
            if accepted < offered {
                blocked_submissions = blocked_submissions
                    .checked_add((offered - accepted) as u64)
                    .ok_or_else(|| SimError("blocked submission count exceeds u64".into()))?;
            }

            for _ in 0..accepted {
                let choice = rng.next() % total_weight;
                let latency = if choice < read_boundary {
                    &scenario.read_latency
                } else if choice < write_boundary {
                    &scenario.write_latency
                } else {
                    &scenario.mixed_latency
                };
                let due = checked_add(now, sample(latency, &mut rng), "completion time")?;
                scheduled.push(Reverse((due, submitted, now)));
                submitted += 1;
            }
        }

        let active = scheduled.len() + overflow.len();
        max_submission_occupancy = max_submission_occupancy.max(active);
        max_completion_occupancy = max_completion_occupancy.max(cq.len());
        max_overflow_occupancy = max_overflow_occupancy.max(overflow.len());

        if completed == scenario.operations {
            break;
        }

        let next_time = if submitted < scenario.operations && active < scenario.queue_depth {
            checked_add(now, 1, "submission time")?
        } else {
            let mut next = None;
            if let Some(Reverse((ready_at, _, _))) = scheduled.peek() {
                next = Some(*ready_at);
            }
            if !cq.is_empty() || !overflow.is_empty() {
                let poll_at = next_poll_after(now, scenario.poll_interval)?;
                next = Some(next.map_or(poll_at, |candidate| candidate.min(poll_at)));
            }
            next.ok_or_else(|| {
                SimError("simulation has outstanding work but no next event".into())
            })?
        };

        if next_time <= now {
            return Err(SimError("simulation event time did not advance".into()));
        }

        if submitted < scenario.operations && active == scenario.queue_depth {
            let skipped_attempts = next_time - now - 1;
            let remaining = scenario.operations - submitted;
            let offered = scenario
                .submit_batch
                .min(remaining.min(usize::MAX as u64) as usize);
            add_blocked(&mut blocked_submissions, offered, skipped_attempts)?;
        }

        let elapsed = next_time - now;
        accumulate_area(&mut submission_area, active, elapsed)?;
        accumulate_area(&mut completion_area, cq.len(), elapsed)?;
        now = next_time;
    }

    latencies.sort_unstable();
    let elapsed_ticks = now;
    let latency_total: u128 = latencies.iter().map(|latency| u128::from(*latency)).sum();
    let latency_count = latencies.len().max(1) as u128;
    let elapsed_denominator = elapsed_ticks.max(1) as f64;

    Ok(ResultMetrics {
        seed: scenario.seed,
        operations: scenario.operations,
        completed,
        queue_depth: scenario.queue_depth,
        submit_batch: scenario.submit_batch,
        poll_batch: scenario.poll_batch,
        poll_interval: scenario.poll_interval,
        elapsed_ticks,
        throughput_ops_per_tick: completed as f64 / elapsed_denominator,
        max_submission_occupancy,
        max_completion_occupancy,
        max_overflow_occupancy,
        mean_submission_occupancy: submission_area as f64 / elapsed_denominator,
        mean_completion_occupancy: completion_area as f64 / elapsed_denominator,
        blocked_submissions,
        overflow_events,
        mean_latency_ticks: latency_total as f64 / latency_count as f64,
        p50_latency_ticks: quantile_nearest_rank(&latencies, 50),
        p95_latency_ticks: quantile_nearest_rank(&latencies, 95),
        p99_latency_ticks: quantile_nearest_rank(&latencies, 99),
        completion_batches,
        mean_completion_batch: completion_batch_items as f64 / completion_batches.max(1) as f64,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sweep {
    pub base: Scenario,
    pub queue_depths: Vec<usize>,
}

pub fn run_sweep(sweep: &Sweep) -> Result<Vec<ResultMetrics>, SimError> {
    if sweep.queue_depths.is_empty() {
        return Err(SimError("queue_depths must not be empty".into()));
    }
    sweep
        .queue_depths
        .iter()
        .map(|depth| {
            let mut scenario = sweep.base.clone();
            scenario.queue_depth = *depth;
            simulate(&scenario)
        })
        .collect()
}

pub fn run_sweep_report(sweep: &Sweep) -> Result<SweepReport, SimError> {
    let results = run_sweep(sweep)?;
    let baseline = results
        .first()
        .ok_or_else(|| SimError("queue_depths must not be empty".into()))?;
    let comparisons = results
        .iter()
        .map(|result| SweepComparison {
            baseline_queue_depth: baseline.queue_depth,
            queue_depth: result.queue_depth,
            throughput_delta_ops_per_tick: result.throughput_ops_per_tick
                - baseline.throughput_ops_per_tick,
            throughput_ratio: result.throughput_ops_per_tick / baseline.throughput_ops_per_tick,
            p95_latency_delta_ticks: result.p95_latency_ticks as f64
                - baseline.p95_latency_ticks as f64,
            blocked_submissions_delta: result.blocked_submissions as f64
                - baseline.blocked_submissions as f64,
            overflow_events_delta: result.overflow_events as f64 - baseline.overflow_events as f64,
        })
        .collect();
    Ok(SweepReport {
        baseline_queue_depth: baseline.queue_depth,
        results,
        comparisons,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenario() -> Scenario {
        Scenario {
            version: 1,
            operations: 80,
            seed: 7,
            queue_depth: 4,
            submit_batch: 5,
            poll_batch: 3,
            poll_interval: 2,
            workload: Workload {
                read: 50,
                write: 30,
                mixed: 20,
            },
            read_latency: Latency::Fixed { ticks: 2 },
            write_latency: Latency::Uniform { min: 1, max: 4 },
            mixed_latency: Latency::Fixed { ticks: 3 },
        }
    }

    #[test]
    fn seeded_sweep_is_repeatable_and_bounded() {
        let sweep = Sweep {
            base: scenario(),
            queue_depths: vec![1, 2, 8],
        };
        let first = run_sweep_report(&sweep).unwrap();
        let second = run_sweep_report(&sweep).unwrap();
        assert_eq!(
            serde_json::to_string(&first).unwrap(),
            serde_json::to_string(&second).unwrap()
        );
        assert_eq!(first.baseline_queue_depth, 1);
        for result in &first.results {
            assert_eq!(result.completed, sweep.base.operations);
            assert!(result.max_submission_occupancy <= result.queue_depth);
            assert!(result.max_completion_occupancy <= result.queue_depth);
            assert!(result.max_overflow_occupancy <= result.queue_depth);
            assert!(result.throughput_ops_per_tick > 0.0);
        }
        assert_eq!(first.comparisons.len(), 3);
        assert_eq!(first.comparisons[0].throughput_ratio, 1.0);
    }

    #[test]
    fn counts_only_real_blocked_submission_attempts() {
        let mut scenario = scenario();
        scenario.operations = 10;
        scenario.queue_depth = 1;
        scenario.submit_batch = 4;
        scenario.poll_batch = 1;
        scenario.poll_interval = 1;
        scenario.read_latency = Latency::Fixed { ticks: 1 };
        scenario.write_latency = Latency::Fixed { ticks: 1 };
        scenario.mixed_latency = Latency::Fixed { ticks: 1 };

        let result = simulate(&scenario).unwrap();
        assert_eq!(result.blocked_submissions, 24);
        assert_eq!(result.completed, scenario.operations);
    }

    #[test]
    fn full_completion_queue_uses_bounded_overflow_and_backpressures() {
        let mut scenario = scenario();
        scenario.operations = 24;
        scenario.queue_depth = 2;
        scenario.submit_batch = 2;
        scenario.poll_batch = 2;
        scenario.poll_interval = 10;
        scenario.read_latency = Latency::Fixed { ticks: 1 };
        scenario.write_latency = Latency::Fixed { ticks: 1 };
        scenario.mixed_latency = Latency::Fixed { ticks: 1 };

        let result = simulate(&scenario).unwrap();
        assert!(result.overflow_events > 0);
        assert_eq!(result.max_overflow_occupancy, scenario.queue_depth);
        assert_eq!(result.max_completion_occupancy, scenario.queue_depth);
        assert!(result.blocked_submissions > 0);
        assert_eq!(result.completed, scenario.operations);
    }

    #[test]
    fn rejects_invalid_weights_and_latency_ranges() {
        let mut invalid = scenario();
        invalid.workload = Workload {
            read: 0,
            write: 0,
            mixed: 0,
        };
        assert!(simulate(&invalid).is_err());

        let mut invalid = scenario();
        invalid.read_latency = Latency::Uniform { min: 9, max: 2 };
        assert!(simulate(&invalid).is_err());
    }
}
