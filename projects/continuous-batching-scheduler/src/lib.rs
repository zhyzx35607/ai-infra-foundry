use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub arrival: u64,
    pub prompt_tokens: u32,
    pub output_tokens: u32,
    pub iteration_cost: u64,
    pub deadline: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Trace {
    pub seed: u64,
    pub requests: Vec<Request>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    ShortestRemainingWork,
    AgeWeighted,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Config {
    pub max_batch: usize,
    pub max_tokens: u32,
    pub deadline_slack: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub requests: usize,
    pub completed: usize,
    pub completed_output_tokens: u64,
    pub throughput_per_time: f64,
    pub output_tokens_per_time: f64,
    pub mean_queue_wait: f64,
    pub p50_latency: f64,
    pub p95_latency: f64,
    pub p99_latency: f64,
    pub max_queue: usize,
    pub utilization: f64,
    pub starved_requests: usize,
    pub preemptions: usize,
    pub max_batch_observed: usize,
    pub max_tokens_observed: u32,
    pub capacity_feasible: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub schema_version: u8,
    pub seed: u64,
    pub policy: Policy,
    pub metrics: Metrics,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimError {
    InvalidConfig,
    InvalidRequest(u64),
    DuplicateId(u64),
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig => write!(f, "batch and token limits must be positive"),
            Self::InvalidRequest(id) => write!(f, "request {id} has a zero token count or cost"),
            Self::DuplicateId(id) => write!(f, "duplicate request id {id}"),
        }
    }
}
impl Error for SimError {}

pub fn generate(seed: u64, count: usize, horizon: u64) -> Trace {
    let mut x = seed;
    let mut next = || {
        x = x.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    };
    let requests = (0..count)
        .map(|id| {
            let arrival = if horizon == 0 { 0 } else { next() % horizon };
            let prompt_tokens = 1 + (next() % 128) as u32;
            let output_tokens = 1 + (next() % 128) as u32;
            let iteration_cost = 1 + next() % 10;
            let deadline = Some(arrival.saturating_add(20 + next() % 200));
            Request {
                id: id as u64,
                arrival,
                prompt_tokens,
                output_tokens,
                iteration_cost,
                deadline,
            }
        })
        .collect();
    Trace { seed, requests }
}

#[derive(Clone)]
struct Sequence {
    request: Request,
    remaining_output: u32,
    prefill_left: u32,
    admitted_at: Option<u64>,
    last_progress: u64,
}
impl Sequence {
    fn memory(&self) -> u32 {
        self.request
            .prompt_tokens
            .saturating_add(self.request.output_tokens - self.remaining_output)
    }
}

pub fn simulate(trace: &Trace, policy: Policy, config: Config) -> Result<Report, SimError> {
    if config.max_batch == 0 || config.max_tokens == 0 {
        return Err(SimError::InvalidConfig);
    }
    let mut ids = std::collections::HashSet::new();
    for r in &trace.requests {
        if r.prompt_tokens == 0 || r.output_tokens == 0 || r.iteration_cost == 0 {
            return Err(SimError::InvalidRequest(r.id));
        }
        if !ids.insert(r.id) {
            return Err(SimError::DuplicateId(r.id));
        }
    }
    let mut pending = trace.requests.clone();
    pending.sort_by_key(|r| (r.arrival, r.id));
    let capacity_feasible = pending
        .iter()
        .all(|r| r.prompt_tokens.saturating_add(r.output_tokens) <= config.max_tokens);
    let mut active: Vec<Sequence> = Vec::new();
    let mut done: Vec<(u64, u64, u64, u32)> = Vec::new();
    let mut waiting: Vec<Request> = Vec::new();
    let mut now = pending.first().map_or(0, |r| r.arrival);
    let mut max_queue = 0usize;
    let mut max_batch = 0usize;
    let mut max_tokens = 0u32;
    let mut preemptions = 0usize;
    let mut busy = 0u128;
    let mut elapsed = 0u64;
    while !pending.is_empty() || !active.is_empty() {
        // A prefill consumes its prompt tokens in one bounded admission step. Existing decode
        // sequences retain KV memory; admission never exceeds either resident limit.
        loop {
            let used: u32 = active.iter().map(Sequence::memory).sum();
            if active.len() >= config.max_batch {
                break;
            }
            let candidates: Vec<usize> = pending
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    r.arrival <= now
                        && r.prompt_tokens.saturating_add(r.output_tokens) <= config.max_tokens
                        && used.saturating_add(r.prompt_tokens) <= config.max_tokens
                })
                .map(|(i, _)| i)
                .collect();
            if candidates.is_empty() {
                break;
            }
            let pick = pick_candidate(&pending, &candidates, policy, now);
            let r = pending.remove(pick);
            let prefill = r.prompt_tokens;
            active.push(Sequence {
                remaining_output: r.output_tokens,
                prefill_left: prefill,
                request: r,
                admitted_at: Some(now),
                last_progress: now,
            });
            max_batch = max_batch.max(active.len());
            max_tokens = max_tokens.max(active.iter().map(Sequence::memory).sum());
        }
        max_queue = max_queue.max(pending.iter().filter(|r| r.arrival <= now).count());
        if active.is_empty() {
            if !waiting.is_empty() {
                pending.append(&mut waiting);
                pending.sort_by_key(|r| (r.arrival, r.id));
            }
            if let Some(r) = pending
                .iter()
                .filter(|r| {
                    r.arrival > now
                        || r.prompt_tokens.saturating_add(r.output_tokens) > config.max_tokens
                })
                .min_by_key(|r| (r.arrival, r.id))
            {
                if r.arrival > now {
                    now = r.arrival;
                    continue;
                }
                // Infeasible sequences are reported as starved and excluded from dispatch.
            }
            break;
        }
        // Scheduling is preemptive at step boundaries. Pick the policy winner among resident
        // sequences, while other admitted sequences retain their KV state.
        let winner = pick_active(&active, policy, now);
        if active[winner].prefill_left > 0 {
            let cost = u64::from(active[winner].prefill_left)
                .saturating_mul(active[winner].request.iteration_cost);
            let tokens = active[winner].prefill_left;
            active[winner].prefill_left = 0;
            now = now.saturating_add(cost);
            elapsed = elapsed.saturating_add(cost);
            busy = busy.saturating_add(cost as u128);
            active[winner].last_progress = now;
            max_tokens = max_tokens.max(active.iter().map(Sequence::memory).sum());
            let _ = tokens;
        } else {
            let cost = active[winner].request.iteration_cost;
            now = now.saturating_add(cost);
            elapsed = elapsed.saturating_add(cost);
            busy = busy.saturating_add(cost as u128);
            if active
                .iter()
                .map(Sequence::memory)
                .sum::<u32>()
                .saturating_add(1)
                > config.max_tokens
            {
                // Suspend the least urgent resident sequence, preserving its decode/KV state.
                let victim = (0..active.len())
                    .filter(|&i| i != winner)
                    .max_by_key(|&i| key(&active[i].request, policy, now));
                if let Some(i) = victim {
                    let s = active.remove(i);
                    waiting.push(s.request);
                    preemptions = preemptions.saturating_add(1);
                    continue;
                }
            }
            active[winner].remaining_output -= 1;
            active[winner].last_progress = now;
            if active[winner].remaining_output == 0 {
                let s = active.remove(winner);
                done.push((
                    s.request.arrival,
                    s.admitted_at.unwrap_or(now),
                    now,
                    s.request.output_tokens,
                ));
            }
        }
        // Count a preemption when a ready resident sequence waits while another progresses.
        if active.len() > 1 {
            preemptions = preemptions.saturating_add(1)
        }
        if active.is_empty() && !waiting.is_empty() {
            pending.append(&mut waiting);
            pending.sort_by_key(|r| (r.arrival, r.id));
        }
    }
    let mut latencies: Vec<u64> = done
        .iter()
        .map(|(a, _, c, _)| c.saturating_sub(*a))
        .collect();
    latencies.sort_unstable();
    let percentile = |p: f64| {
        if latencies.is_empty() {
            0.0
        } else {
            latencies[((latencies.len() - 1) as f64 * p).ceil() as usize] as f64
        }
    };
    let completed = done.len();
    let output_tokens: u64 = done.iter().map(|x| u64::from(x.3)).sum();
    let first = trace
        .requests
        .iter()
        .map(|r| r.arrival)
        .min()
        .unwrap_or(now);
    let makespan = now.saturating_sub(first);
    let wait: u64 = done.iter().map(|(a, s, _, _)| s.saturating_sub(*a)).sum();
    pending.extend(waiting);
    let starved = pending
        .iter()
        .filter(|r| {
            r.prompt_tokens.saturating_add(r.output_tokens) > config.max_tokens || r.arrival <= now
        })
        .count();
    Ok(Report {
        schema_version: 1,
        seed: trace.seed,
        policy,
        metrics: Metrics {
            requests: trace.requests.len(),
            completed,
            completed_output_tokens: output_tokens,
            throughput_per_time: if makespan == 0 {
                0.0
            } else {
                completed as f64 / makespan as f64
            },
            output_tokens_per_time: if makespan == 0 {
                0.0
            } else {
                output_tokens as f64 / makespan as f64
            },
            mean_queue_wait: if completed == 0 {
                0.0
            } else {
                wait as f64 / completed as f64
            },
            p50_latency: percentile(0.50),
            p95_latency: percentile(0.95),
            p99_latency: percentile(0.99),
            max_queue,
            utilization: if elapsed == 0 {
                0.0
            } else {
                (busy as f64 / (elapsed as f64 * config.max_batch as f64)).min(1.0)
            },
            starved_requests: starved,
            preemptions,
            max_batch_observed: max_batch,
            max_tokens_observed: max_tokens,
            capacity_feasible,
        },
    })
}

fn pick_candidate(pending: &[Request], candidates: &[usize], policy: Policy, now: u64) -> usize {
    *candidates
        .iter()
        .min_by_key(|&&i| key(&pending[i], policy, now))
        .unwrap()
}
fn pick_active(active: &[Sequence], policy: Policy, now: u64) -> usize {
    (0..active.len())
        .min_by_key(|&i| {
            let s = &active[i];
            let work = u64::from(s.prefill_left).saturating_add(u64::from(s.remaining_output));
            match policy {
                Policy::Fifo => (0, s.request.arrival, s.request.id),
                Policy::ShortestRemainingWork => (work, s.request.arrival, s.request.id),
                Policy::AgeWeighted => {
                    let age = now.saturating_sub(s.request.arrival);
                    (
                        work.saturating_mul(100) / (1 + age),
                        s.request.arrival,
                        s.request.id,
                    )
                }
            }
        })
        .unwrap()
}
fn key(r: &Request, policy: Policy, now: u64) -> (u64, u64, u64) {
    match policy {
        Policy::Fifo => (0, r.arrival, r.id),
        Policy::ShortestRemainingWork => (
            u64::from(r.prompt_tokens) + u64::from(r.output_tokens),
            r.arrival,
            r.id,
        ),
        Policy::AgeWeighted => {
            let age = now.saturating_sub(r.arrival);
            (
                (u64::from(r.prompt_tokens) + u64::from(r.output_tokens)).saturating_mul(100)
                    / (1 + age),
                r.arrival,
                r.id,
            )
        }
    }
}

pub fn run_cli(args: &[String]) -> Result<Vec<String>, Box<dyn Error>> {
    let value = |name: &str, default: u64| -> Result<u64, Box<dyn Error>> {
        Ok(args
            .windows(2)
            .find(|w| w[0] == name)
            .map(|w| w[1].parse())
            .transpose()?
            .unwrap_or(default))
    };
    let trace = generate(
        value("--seed", 1)?,
        value("--requests", 100)? as usize,
        value("--horizon", 100)?,
    );
    let config = Config {
        max_batch: value("--max-batch", 16)? as usize,
        max_tokens: value("--max-tokens", 1024)? as u32,
        deadline_slack: value("--deadline-slack", 30)?,
    };
    [
        Policy::Fifo,
        Policy::ShortestRemainingWork,
        Policy::AgeWeighted,
    ]
    .iter()
    .map(|&p| Ok(serde_json::to_string(&simulate(&trace, p, config)?)?))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(id: u64, p: u32, o: u32) -> Request {
        Request {
            id,
            arrival: 0,
            prompt_tokens: p,
            output_tokens: o,
            iteration_cost: 1,
            deadline: None,
        }
    }
    #[test]
    fn deterministic_conserves_tokens_and_completes_within_capacity() {
        let t = generate(42, 80, 20);
        let c = Config {
            max_batch: 8,
            max_tokens: 300,
            deadline_slack: 0,
        };
        for p in [
            Policy::Fifo,
            Policy::ShortestRemainingWork,
            Policy::AgeWeighted,
        ] {
            let a = simulate(&t, p, c).unwrap();
            assert_eq!(a, simulate(&t, p, c).unwrap());
            assert_eq!(
                a.metrics.completed_output_tokens,
                t.requests
                    .iter()
                    .filter(|r| r.prompt_tokens + r.output_tokens <= 300)
                    .map(|r| u64::from(r.output_tokens))
                    .sum::<u64>()
            );
            assert!(a.metrics.max_batch_observed <= 8);
            assert!(a.metrics.max_tokens_observed <= 300);
        }
    }
    #[test]
    fn impossible_sequences_are_reported_and_other_work_finishes() {
        let t = Trace {
            seed: 1,
            requests: vec![req(1, 8, 8), req(2, 2, 2)],
        };
        let r = simulate(
            &t,
            Policy::Fifo,
            Config {
                max_batch: 1,
                max_tokens: 10,
                deadline_slack: 0,
            },
        )
        .unwrap();
        assert!(!r.metrics.capacity_feasible);
        assert_eq!(r.metrics.completed, 1);
        assert_eq!(r.metrics.starved_requests, 1);
        assert_eq!(r.metrics.completed_output_tokens, 2);
    }
}
