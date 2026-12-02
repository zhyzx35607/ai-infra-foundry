use serde::{Deserialize, Serialize};
use std::error::Error;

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
    BoundedDeadline,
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
    pub throughput_per_time: f64,
    pub mean_queue_wait: f64,
    pub p50_latency: f64,
    pub p95_latency: f64,
    pub p99_latency: f64,
    pub max_queue: usize,
    pub utilization: f64,
    pub starved_requests: usize,
    pub max_batch_observed: usize,
    pub max_tokens_observed: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub schema_version: u8,
    pub seed: u64,
    pub policy: Policy,
    pub metrics: Metrics,
}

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

pub fn simulate(trace: &Trace, policy: Policy, config: Config) -> Result<Report, Box<dyn Error>> {
    if config.max_batch == 0 || config.max_tokens == 0 {
        return Err("batch and token limits must be positive".into());
    }
    if trace
        .requests
        .iter()
        .any(|r| r.prompt_tokens == 0 || r.output_tokens == 0 || r.iteration_cost == 0)
    {
        return Err("request costs and token counts must be positive".into());
    }
    let mut pending = trace.requests.clone();
    pending.sort_by_key(|r| (r.arrival, r.id));
    let starved = pending
        .iter()
        .filter(|r| r.prompt_tokens > config.max_tokens)
        .count();
    pending.retain(|r| r.prompt_tokens <= config.max_tokens);
    let mut active: Vec<(Request, u64, u32)> = Vec::new();
    let mut done: Vec<(u64, u64, u64)> = Vec::new();
    let mut now = pending.first().map_or(0, |r| r.arrival);
    let mut area_busy = 0u64;
    let mut elapsed = 0u64;
    let mut max_queue = 0usize;
    let mut max_batch = 0usize;
    let mut max_tokens = 0u32;
    while !pending.is_empty() || !active.is_empty() {
        while active.len() < config.max_batch {
            let already_used: u32 = active.iter().map(|(r, _, _)| r.prompt_tokens).sum();
            let candidates: Vec<usize> = pending
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    r.arrival <= now
                        && active.len() < config.max_batch
                        && already_used.saturating_add(r.prompt_tokens) <= config.max_tokens
                })
                .map(|(i, _)| i)
                .collect();
            if candidates.is_empty() {
                break;
            }
            let pick = match policy {
                Policy::Fifo => candidates[0],
                Policy::BoundedDeadline => {
                    let urgent = candidates
                        .iter()
                        .copied()
                        .filter(|&i| {
                            pending[i]
                                .deadline
                                .is_some_and(|d| d <= now.saturating_add(config.deadline_slack))
                        })
                        .collect::<Vec<_>>();
                    *urgent
                        .iter()
                        .min_by_key(|&&i| {
                            (
                                pending[i].deadline.unwrap_or(u64::MAX),
                                pending[i].arrival,
                                pending[i].id,
                            )
                        })
                        .or_else(|| {
                            candidates
                                .iter()
                                .min_by_key(|&&i| (pending[i].arrival, pending[i].id))
                        })
                        .unwrap()
                }
            };
            let r = pending.remove(pick);
            let remaining = r.output_tokens;
            active.push((r, now, remaining));
            max_batch = max_batch.max(active.len());
            let used: u32 = active.iter().map(|(r, _, _)| r.prompt_tokens).sum();
            max_tokens = max_tokens.max(used);
            if active.len() == config.max_batch || used >= config.max_tokens {
                break;
            }
        }
        max_queue = max_queue.max(pending.iter().filter(|r| r.arrival <= now).count());
        if active.is_empty() {
            if let Some(r) = pending.first() {
                now = r.arrival;
                continue;
            }
            break;
        }
        let step = active
            .iter()
            .map(|(r, _, _)| r.iteration_cost)
            .max()
            .unwrap_or(1);
        let step = step.max(1);
        let batch = active.len() as u64;
        area_busy = area_busy.saturating_add(batch.saturating_mul(step));
        elapsed = elapsed.saturating_add(step);
        now = now.saturating_add(step);
        let mut keep = Vec::new();
        for (r, start, left) in active.drain(..) {
            if left <= 1 {
                done.push((r.arrival, start, now));
            } else {
                keep.push((r, start, left - 1));
            }
        }
        active = keep;
    }
    let mut latencies: Vec<u64> = done.iter().map(|(a, _, c)| c.saturating_sub(*a)).collect();
    latencies.sort_unstable();
    let percentile = |p: f64| -> f64 {
        if latencies.is_empty() {
            0.0
        } else {
            latencies[((latencies.len() - 1) as f64 * p).ceil() as usize] as f64
        }
    };
    let completed = done.len();
    let makespan = now.saturating_sub(
        trace
            .requests
            .iter()
            .map(|r| r.arrival)
            .min()
            .unwrap_or(now),
    );
    let waits: u64 = done
        .iter()
        .map(|(arrival, start, _)| start.saturating_sub(*arrival))
        .sum();
    let mean_wait = if completed == 0 {
        0.0
    } else {
        waits as f64 / completed as f64
    };
    Ok(Report {
        schema_version: 1,
        seed: trace.seed,
        policy,
        metrics: Metrics {
            requests: trace.requests.len(),
            completed,
            throughput_per_time: if makespan == 0 {
                0.0
            } else {
                completed as f64 / makespan as f64
            },
            mean_queue_wait: mean_wait,
            p50_latency: percentile(0.50),
            p95_latency: percentile(0.95),
            p99_latency: percentile(0.99),
            max_queue,
            utilization: if elapsed == 0 {
                0.0
            } else {
                (area_busy as f64 / (elapsed as f64 * config.max_batch as f64)).min(1.0)
            },
            starved_requests: starved + pending.len(),
            max_batch_observed: max_batch,
            max_tokens_observed: max_tokens,
        },
    })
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
    let seed = value("--seed", 1)?;
    let count = value("--requests", 100)? as usize;
    let horizon = value("--horizon", 100)?;
    let config = Config {
        max_batch: value("--max-batch", 16)? as usize,
        max_tokens: value("--max-tokens", 1024)? as u32,
        deadline_slack: value("--deadline-slack", 30)?,
    };
    let trace = generate(seed, count, horizon);
    [Policy::Fifo, Policy::BoundedDeadline]
        .iter()
        .map(|&p| Ok(serde_json::to_string(&simulate(&trace, p, config)?)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seeded_comparison_is_repeatable_and_within_limits() {
        let t = generate(42, 80, 20);
        let c = Config {
            max_batch: 8,
            max_tokens: 300,
            deadline_slack: 20,
        };
        for p in [Policy::Fifo, Policy::BoundedDeadline] {
            let a = simulate(&t, p, c).unwrap();
            let b = simulate(&t, p, c).unwrap();
            assert_eq!(a, b);
            assert!(a.metrics.max_batch_observed <= 8);
            assert!(a.metrics.max_tokens_observed <= 300);
        }
    }
}
