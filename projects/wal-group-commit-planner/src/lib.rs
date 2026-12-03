use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub workload: Workload,
    pub flush_latency: Distribution,
    pub policy: SyncPolicy,
    pub max_batch_size: usize,
    pub batching_delay_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub commits: usize,
    pub arrival_rate_per_sec: f64,
    pub seed: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Distribution {
    Fixed { ms: f64 },
    Uniform { min_ms: f64, max_ms: f64 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SyncPolicy {
    EveryCommit,
    GroupCommit,
    Periodic { interval_ms: f64 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Flush {
    pub start_ms: f64,
    pub complete_ms: f64,
    pub commits: usize,
    pub timeout_driven: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub offered_commits: usize,
    pub flushes: usize,
    pub commits_per_flush: f64,
    pub throughput_per_sec: f64,
    pub queue_delay_p50_ms: f64,
    pub queue_delay_p95_ms: f64,
    pub queue_delay_p99_ms: f64,
    pub timeout_partial_batches: usize,
    pub durability_delay_p99_ms: f64,
    pub flush_events: Vec<Flush>,
}

#[derive(Clone, Copy, Debug)]
struct Event {
    at: f64,
    id: usize,
}
impl PartialEq for Event {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at && self.id == other.id
    }
}
impl Eq for Event {}
impl PartialOrd for Event {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Event {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .at
            .total_cmp(&self.at)
            .then_with(|| other.id.cmp(&self.id))
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.workload.commits == 0 || self.max_batch_size == 0 {
            return Err("commit count and maximum batch size must be positive".into());
        }
        if !self.workload.arrival_rate_per_sec.is_finite()
            || self.workload.arrival_rate_per_sec <= 0.0
            || !self.batching_delay_ms.is_finite()
            || self.batching_delay_ms < 0.0
        {
            return Err("arrival rate and batching delay are invalid".into());
        }
        match self.flush_latency {
            Distribution::Fixed { ms } if ms.is_finite() && ms >= 0.0 => {}
            Distribution::Uniform { min_ms, max_ms }
                if min_ms.is_finite()
                    && max_ms.is_finite()
                    && min_ms >= 0.0
                    && max_ms >= min_ms => {}
            _ => return Err("flush latency distribution is invalid".into()),
        }
        if let SyncPolicy::Periodic { interval_ms } = self.policy {
            if !interval_ms.is_finite() || interval_ms <= 0.0 {
                return Err("periodic interval must be positive and finite".into());
            }
        }
        Ok(())
    }
}

pub fn simulate(config: &Config) -> Result<Metrics, String> {
    config.validate()?;
    let arrivals = generate_arrivals(&config.workload);
    let mut pending = Vec::<(usize, f64)>::new();
    let mut events = BinaryHeap::new();
    for (id, at) in arrivals.iter().copied().enumerate() {
        events.push(Event { at, id });
    }
    let mut rng = Rng(config.workload.seed ^ 0xd1b54a32d192ed03);
    let mut flushes = Vec::new();
    let mut delays = Vec::with_capacity(arrivals.len());
    let mut durability_delays = Vec::with_capacity(arrivals.len());
    let mut next_tick = match config.policy {
        SyncPolicy::Periodic { interval_ms } => interval_ms,
        _ => f64::INFINITY,
    };
    let mut timer = f64::INFINITY;
    while !events.is_empty() || !pending.is_empty() {
        let arrival = events.peek().map_or(f64::INFINITY, |e| e.at);
        let timeout = if pending.is_empty() || !matches!(config.policy, SyncPolicy::GroupCommit) {
            f64::INFINITY
        } else {
            timer
        };
        let at = arrival.min(timeout).min(next_tick);
        if !at.is_finite() {
            break;
        }
        let now = at;
        if arrival <= now {
            let e = events.pop().expect("arrival exists");
            if matches!(config.policy, SyncPolicy::EveryCommit) {
                flushes.push(make_flush(
                    vec![(e.id, e.at)],
                    now,
                    false,
                    config,
                    &mut rng,
                    &mut delays,
                    &mut durability_delays,
                ));
            } else {
                if pending.is_empty() && matches!(config.policy, SyncPolicy::GroupCommit) {
                    timer = now + config.batching_delay_ms;
                }
                pending.push((e.id, e.at));
                if pending.len() >= config.max_batch_size {
                    let batch = std::mem::take(&mut pending);
                    flushes.push(make_flush(
                        batch,
                        now,
                        false,
                        config,
                        &mut rng,
                        &mut delays,
                        &mut durability_delays,
                    ));
                    timer = f64::INFINITY;
                }
            }
        } else if timeout <= now {
            let batch = std::mem::take(&mut pending);
            flushes.push(make_flush(
                batch,
                now,
                true,
                config,
                &mut rng,
                &mut delays,
                &mut durability_delays,
            ));
            timer = f64::INFINITY;
        } else {
            let SyncPolicy::Periodic { interval_ms } = config.policy else {
                unreachable!()
            };
            if !pending.is_empty() {
                let batch = std::mem::take(&mut pending);
                flushes.push(make_flush(
                    batch,
                    now,
                    false,
                    config,
                    &mut rng,
                    &mut delays,
                    &mut durability_delays,
                ));
                timer = f64::INFINITY;
            }
            next_tick += interval_ms;
        }
    }
    let elapsed = flushes.last().map_or(0.0, |f| f.complete_ms);
    let n = config.workload.commits;
    Ok(Metrics {
        offered_commits: n,
        flushes: flushes.len(),
        commits_per_flush: if flushes.is_empty() {
            0.0
        } else {
            n as f64 / flushes.len() as f64
        },
        throughput_per_sec: if elapsed > 0.0 {
            n as f64 * 1000.0 / elapsed
        } else {
            0.0
        },
        queue_delay_p50_ms: percentile(&delays, 0.50),
        queue_delay_p95_ms: percentile(&delays, 0.95),
        queue_delay_p99_ms: percentile(&delays, 0.99),
        timeout_partial_batches: flushes.iter().filter(|f| f.timeout_driven).count(),
        durability_delay_p99_ms: percentile(&durability_delays, 0.99),
        flush_events: flushes,
    })
}

fn make_flush(
    batch: Vec<(usize, f64)>,
    start: f64,
    timeout_driven: bool,
    config: &Config,
    rng: &mut Rng,
    delays: &mut Vec<f64>,
    durability_delays: &mut Vec<f64>,
) -> Flush {
    let latency = match config.flush_latency {
        Distribution::Fixed { ms } => ms,
        Distribution::Uniform { min_ms, max_ms } => min_ms + rng.unit() * (max_ms - min_ms),
    };
    let complete = start + latency;
    for (_, arrival) in &batch {
        delays.push(start - arrival);
        durability_delays.push(complete - arrival);
    }
    Flush {
        start_ms: start,
        complete_ms: complete,
        commits: batch.len(),
        timeout_driven,
    }
}

pub fn generate_arrivals(workload: &Workload) -> Vec<f64> {
    let mut rng = Rng(workload.seed);
    let mut at = 0.0;
    (0..workload.commits)
        .map(|_| {
            at += -rng.unit().ln() * 1000.0 / workload.arrival_rate_per_sec;
            at
        })
        .collect()
}

fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[((sorted.len() - 1) as f64 * p).ceil() as usize]
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() as f64 + 1.0) / (u64::MAX as f64 + 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(rate: f64, delay: f64) -> Config {
        Config {
            workload: Workload {
                commits: 100,
                arrival_rate_per_sec: rate,
                seed: 19,
            },
            flush_latency: Distribution::Fixed { ms: 3.0 },
            policy: SyncPolicy::GroupCommit,
            max_batch_size: 8,
            batching_delay_ms: delay,
        }
    }
    #[test]
    fn fixed_arrivals_batch_with_bound_and_repeat_exactly() {
        let mut c = config(1_000_000.0, 0.25);
        c.workload.commits = 16;
        let a = simulate(&c).unwrap();
        assert_eq!(a, simulate(&c).unwrap());
        assert!(a.flushes < a.offered_commits);
        assert!(a.flush_events.iter().all(|f| f.commits <= c.max_batch_size));
        assert!(a
            .flush_events
            .iter()
            .filter(|f| f.timeout_driven)
            .all(|f| f.start_ms <= c.batching_delay_ms + 1e-9));
    }
    #[test]
    fn sparse_arrivals_timeout_into_partial_batches_and_sync_policy_flushes_each() {
        let c = config(1.0, 2.0);
        let batched = simulate(&c).unwrap();
        assert_eq!(batched.timeout_partial_batches, c.workload.commits);
        let mut sync = c.clone();
        sync.policy = SyncPolicy::EveryCommit;
        let strict = simulate(&sync).unwrap();
        assert_eq!(strict.flushes, strict.offered_commits);
    }
}
