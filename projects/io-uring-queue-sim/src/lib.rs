use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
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

fn version() -> u32 { 1 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload { pub read: u32, pub write: u32, pub mixed: u32 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultMetrics {
    pub seed: u64,
    pub operations: u64,
    pub completed: u64,
    pub elapsed_ticks: u64,
    pub throughput_ops_per_tick: f64,
    pub max_submission_occupancy: usize,
    pub max_completion_occupancy: usize,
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

#[derive(Debug, Clone)]
pub struct SimError(pub String);
impl fmt::Display for SimError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for SimError {}

#[derive(Clone)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { let mut x = self.0; x ^= x << 13; x ^= x >> 7; x ^= x << 17; self.0 = x; x }
    fn range(&mut self, min: u64, max: u64) -> u64 { min + self.next() % (max - min + 1) }
}

impl Scenario {
    pub fn validate(&self) -> Result<(), SimError> {
        if self.version != 1 { return Err(SimError("version must be 1".into())); }
        if self.operations == 0 || self.queue_depth == 0 || self.submit_batch == 0 || self.poll_batch == 0 || self.poll_interval == 0 { return Err(SimError("operations, queue_depth, batches, and poll_interval must be positive".into())); }
        let sum = u64::from(self.workload.read) + u64::from(self.workload.write) + u64::from(self.workload.mixed);
        if sum == 0 { return Err(SimError("workload weights must sum to a positive value".into())); }
        for l in [&self.read_latency, &self.write_latency, &self.mixed_latency] {
            if let Latency::Uniform { min, max } = l { if min > max { return Err(SimError("latency minimum exceeds maximum".into())); } }
        }
        Ok(())
    }
}

fn sample(l: &Latency, rng: &mut Rng) -> u64 { match *l { Latency::Fixed { ticks } => ticks, Latency::Uniform { min, max } => rng.range(min, max) } }

pub fn simulate(s: &Scenario) -> Result<ResultMetrics, SimError> {
    s.validate()?;
    let mut rng = Rng(s.seed.max(1));
    let mut pending: BinaryHeap<Reverse<(u64, u64, u64)>> = BinaryHeap::new();
    let mut completions: Vec<(u64, u64, u64)> = Vec::new();
    let mut overflowed: Vec<(u64, u64, u64)> = Vec::new();
    let mut latencies = Vec::with_capacity(s.operations.min(1_000_000) as usize);
    let mut submitted = 0u64;
    let mut completed = 0u64;
    let mut blocked = 0u64;
    let mut overflow = 0u64;
    let mut max_sq = 0usize;
    let mut max_cq = 0usize;
    let mut sq_sum = 0u128;
    let mut cq_sum = 0u128;
    let mut samples = 0u64;
    let mut batches = 0u64;
    let mut batch_items = 0u64;
    let mut now = 0u64;
    let weights = u64::from(s.workload.read) + u64::from(s.workload.write) + u64::from(s.workload.mixed);
    while completed < s.operations {
        while let Some(Reverse((at, submitted_at, id))) = pending.peek().copied() {
            if at > now { break; }
            pending.pop();
            if completions.len() == s.queue_depth { overflow += 1; overflowed.push((submitted_at, id, now)); } else { completions.push((submitted_at, id, now)); }
        }
        while completions.len() < s.queue_depth && !overflowed.is_empty() {
            let (submitted_at, id, produced_at) = overflowed.remove(0);
            completions.push((submitted_at, id, produced_at));
        }
        if now.is_multiple_of(s.poll_interval) && !completions.is_empty() {
            let count = s.poll_batch.min(completions.len());
            batches += 1;
            batch_items += count as u64;
            for (submitted_at, _, _) in completions.drain(..count) { completed += 1; latencies.push(now.saturating_sub(submitted_at)); }
        }
        let mut sq = 0usize;
        while submitted < s.operations && sq < s.submit_batch && pending.len() < s.queue_depth {
            let pick = rng.next() % weights;
            let (lat, weight) = if pick < u64::from(s.workload.read) { (&s.read_latency, 0) } else if pick < u64::from(s.workload.read + s.workload.write) { (&s.write_latency, 1) } else { (&s.mixed_latency, 2) };
            let delay = sample(lat, &mut rng).max(1);
            let id = submitted;
            pending.push(Reverse((now.saturating_add(delay), now, id)));
            let _ = weight;
            submitted += 1;
            sq += 1;
        }
        if submitted < s.operations && sq < s.submit_batch { blocked += (s.submit_batch - sq) as u64; }
        if completed < s.operations && pending.is_empty() && completions.is_empty() && overflowed.is_empty() { return Err(SimError("simulation made no progress".into())); }
        max_sq = max_sq.max(pending.len());
        max_cq = max_cq.max(completions.len());
        sq_sum += pending.len() as u128;
        cq_sum += completions.len() as u128;
        samples += 1;
        now = now.saturating_add(1);
    }
    latencies.sort_unstable();
    let quantile = |p: usize| -> u64 { let ix = ((latencies.len().saturating_sub(1)) * p).div_ceil(100); latencies[ix] };
    let n = latencies.len() as u64;
    Ok(ResultMetrics {
        seed: s.seed, operations: s.operations, completed, elapsed_ticks: now.saturating_sub(1),
        throughput_ops_per_tick: completed as f64 / now.max(1) as f64,
        max_submission_occupancy: max_sq, max_completion_occupancy: max_cq,
        mean_submission_occupancy: sq_sum as f64 / samples.max(1) as f64,
        mean_completion_occupancy: cq_sum as f64 / samples.max(1) as f64,
        blocked_submissions: blocked, overflow_events: overflow,
        mean_latency_ticks: latencies.iter().map(|v| *v as u128).sum::<u128>() as f64 / n.max(1) as f64,
        p50_latency_ticks: quantile(50), p95_latency_ticks: quantile(95), p99_latency_ticks: quantile(99),
        completion_batches: batches, mean_completion_batch: batch_items as f64 / batches.max(1) as f64,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sweep { pub base: Scenario, pub queue_depths: Vec<usize> }

pub fn run_sweep(sweep: &Sweep) -> Result<Vec<ResultMetrics>, SimError> {
    if sweep.queue_depths.is_empty() { return Err(SimError("queue_depths must not be empty".into())); }
    sweep.queue_depths.iter().map(|depth| { let mut s = sweep.base.clone(); s.queue_depth = *depth; simulate(&s) }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario() -> Scenario { Scenario { version: 1, operations: 80, seed: 7, queue_depth: 4, submit_batch: 5, poll_batch: 3, poll_interval: 2, workload: Workload { read: 50, write: 30, mixed: 20 }, read_latency: Latency::Fixed { ticks: 2 }, write_latency: Latency::Uniform { min: 1, max: 4 }, mixed_latency: Latency::Fixed { ticks: 3 } } }
    #[test] fn seeded_run_is_repeatable_and_bounded() { let s = scenario(); let a = simulate(&s).unwrap(); let b = simulate(&s).unwrap(); assert_eq!(serde_json::to_string(&a).unwrap(), serde_json::to_string(&b).unwrap()); assert_eq!(a.completed, s.operations); assert!(a.max_submission_occupancy <= s.queue_depth); assert!(a.max_completion_occupancy <= s.queue_depth); assert!(a.blocked_submissions > 0); }
    #[test] fn sweep_emits_comparable_results() { let base = scenario(); let result = run_sweep(&Sweep { base, queue_depths: vec![1, 2, 8] }).unwrap(); assert_eq!(result.len(), 3); assert!(result.iter().all(|r| r.completed == 80 && r.max_completion_occupancy <= 8 && r.throughput_ops_per_tick > 0.0)); }
}
