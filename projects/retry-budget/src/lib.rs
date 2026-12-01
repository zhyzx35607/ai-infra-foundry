use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Policy {
    /// End-to-end deadline measured from request arrival, in seconds.
    pub deadline_seconds: f64,
    /// Includes the initial attempt.
    pub max_attempts: usize,
    pub backoff: Backoff,
    /// Seed for deterministic full-jitter backoff.
    pub jitter_seed: u64,
    /// Maximum attempts simultaneously in flight, including the primary.
    pub max_concurrent_hedges: usize,
    /// Per-request maximum launched attempt cost units.
    pub request_budget: usize,
    /// Maximum cost across the entire simulation.
    pub total_budget: usize,
    /// Delay after primary launch before a hedge may launch.
    pub hedge_delay_seconds: f64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            deadline_seconds: 1.0,
            max_attempts: 3,
            backoff: Backoff {
                base_seconds: 0.025,
                multiplier: 2.0,
                max_seconds: 0.2,
            },
            jitter_seed: 1,
            max_concurrent_hedges: 2,
            request_budget: 3,
            total_budget: usize::MAX,
            hedge_delay_seconds: 0.05,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Backoff {
    pub base_seconds: f64,
    pub multiplier: f64,
    pub max_seconds: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Retry,
    Hedge,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Trace {
    /// Latency in seconds for each successive attempt. A missing value is treated as unavailable.
    pub latencies_seconds: Vec<f64>,
    /// Whether each attempt fails. Missing values are treated as failures.
    pub failures: Vec<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RequestTrace {
    pub arrival_seconds: f64,
    pub trace: Trace,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub requests: usize,
    pub successes: usize,
    pub success_rate: f64,
    pub p50_seconds: f64,
    pub p95_seconds: f64,
    pub p99_seconds: f64,
    pub attempts: usize,
    pub attempt_amplification: f64,
    pub deadline_exhaustions: usize,
    pub budget_denials: usize,
    pub cancelled_attempts: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Comparison {
    pub retry: Metrics,
    pub hedge: Metrics,
}

#[derive(Clone, Debug)]
struct Event {
    attempt: usize,
    success: bool,
    finish: f64,
}

fn validate(policy: &Policy, requests: &[RequestTrace]) -> anyhow::Result<()> {
    if !policy.deadline_seconds.is_finite()
        || policy.deadline_seconds <= 0.0
        || policy.max_attempts == 0
        || policy.max_concurrent_hedges == 0
        || policy.request_budget == 0
        || !policy.hedge_delay_seconds.is_finite()
        || policy.hedge_delay_seconds < 0.0
        || !policy.backoff.base_seconds.is_finite()
        || policy.backoff.base_seconds < 0.0
        || !policy.backoff.multiplier.is_finite()
        || policy.backoff.multiplier < 1.0
        || !policy.backoff.max_seconds.is_finite()
        || policy.backoff.max_seconds < 0.0
    {
        anyhow::bail!("invalid policy bounds");
    }
    for request in requests {
        if !request.arrival_seconds.is_finite()
            || request.arrival_seconds < 0.0
            || request
                .trace
                .latencies_seconds
                .iter()
                .any(|v| !v.is_finite() || *v < 0.0)
        {
            anyhow::bail!("invalid request trace");
        }
    }
    Ok(())
}

fn random(seed: u64, request: usize, attempt: usize) -> u64 {
    let mut x = seed
        ^ (request as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ (attempt as u64).wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

fn backoff(policy: &Policy, request: usize, attempt: usize) -> f64 {
    let exponent = attempt.saturating_sub(1).min(63) as i32;
    let cap = (policy.backoff.base_seconds * policy.backoff.multiplier.powi(exponent))
        .min(policy.backoff.max_seconds);
    cap * (random(policy.jitter_seed, request, attempt) as f64 / u64::MAX as f64)
}

fn latency(request: &RequestTrace, attempt: usize) -> f64 {
    request
        .trace
        .latencies_seconds
        .get(attempt)
        .copied()
        .unwrap_or(f64::INFINITY)
}
fn failed(request: &RequestTrace, attempt: usize) -> bool {
    request.trace.failures.get(attempt).copied().unwrap_or(true)
}

pub fn simulate(
    policy: &Policy,
    requests: &[RequestTrace],
    strategy: Strategy,
) -> anyhow::Result<Metrics> {
    validate(policy, requests)?;
    let mut metrics = Metrics {
        requests: requests.len(),
        ..Metrics::default()
    };
    let mut global_remaining = policy.total_budget;
    let mut durations = Vec::new();
    for (request_index, request) in requests.iter().enumerate() {
        let deadline = request.arrival_seconds + policy.deadline_seconds;
        let attempt_limit = policy.max_attempts.min(policy.request_budget);
        let mut request_remaining = attempt_limit;
        let mut active = Vec::<Event>::new();
        let mut next_attempt = 0usize;
        let mut next_launch = request.arrival_seconds;
        let mut launch_pending = true;
        let mut success_at: Option<f64> = None;
        let mut had_budget_denial = false;
        let mut retry_ready = false;
        loop {
            active.sort_by(|a, b| {
                a.finish
                    .total_cmp(&b.finish)
                    .then_with(|| a.attempt.cmp(&b.attempt))
            });
            let next_finish = active.first().map_or(f64::INFINITY, |event| event.finish);
            let slot_available = match strategy {
                Strategy::Retry => active.is_empty() && (retry_ready || next_attempt == 0),
                Strategy::Hedge => active.len() < policy.max_concurrent_hedges,
            };
            let launch_time = if launch_pending && slot_available && next_launch <= deadline {
                next_launch
            } else {
                f64::INFINITY
            };
            let now = launch_time.min(next_finish);
            if !now.is_finite() || now > deadline {
                break;
            }

            if next_finish <= launch_time {
                let event = active.remove(0);
                if event.success && event.finish <= deadline {
                    success_at = Some(event.finish);
                    metrics.cancelled_attempts += active.len();
                    break;
                }
                if strategy == Strategy::Retry && request_remaining > 0 {
                    next_launch = event.finish
                        + backoff(policy, request_index, attempt_limit - request_remaining + 1);
                    launch_pending = true;
                    retry_ready = true;
                } else if strategy == Strategy::Hedge && request_remaining > 0 {
                    next_launch = event.finish;
                    launch_pending = active.is_empty();
                }
                continue;
            }

            if request_remaining == 0 {
                launch_pending = false;
                continue;
            }
            if global_remaining == 0 {
                had_budget_denial = true;
                launch_pending = false;
                continue;
            }
            let duration = latency(request, next_attempt);
            if !duration.is_finite() {
                launch_pending = false;
                continue;
            }
            active.push(Event {
                attempt: next_attempt,
                success: !failed(request, next_attempt),
                finish: now + duration,
            });
            request_remaining -= 1;
            global_remaining -= 1;
            metrics.attempts += 1;
            next_attempt += 1;
            retry_ready = false;
            if strategy == Strategy::Hedge && request_remaining > 0 {
                next_launch = now + policy.hedge_delay_seconds;
                launch_pending = true;
            } else {
                launch_pending = false;
            }
        }
        if let Some(at) = success_at {
            metrics.successes += 1;
            durations.push(at - request.arrival_seconds);
        } else {
            if had_budget_denial {
                metrics.budget_denials += 1;
            }
            metrics.deadline_exhaustions += 1;
            durations.push(policy.deadline_seconds);
        }
    }
    durations.sort_by(f64::total_cmp);
    metrics.success_rate = ratio(metrics.successes, metrics.requests);
    metrics.attempt_amplification = ratio(metrics.attempts, metrics.requests);
    metrics.p50_seconds = quantile(&durations, 0.50);
    metrics.p95_seconds = quantile(&durations, 0.95);
    metrics.p99_seconds = quantile(&durations, 0.99);
    Ok(metrics)
}

fn ratio(n: usize, d: usize) -> f64 {
    if d == 0 {
        0.0
    } else {
        n as f64 / d as f64
    }
}
fn quantile(values: &[f64], q: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values[((values.len() - 1) as f64 * q).ceil() as usize]
}

pub fn compare(policy: &Policy, requests: &[RequestTrace]) -> anyhow::Result<Comparison> {
    Ok(Comparison {
        retry: simulate(policy, requests, Strategy::Retry)?,
        hedge: simulate(policy, requests, Strategy::Hedge)?,
    })
}

/// Build deterministic correlated latency and failure traces from a seed.
pub fn seeded_scenario(seed: u64, count: usize) -> Vec<RequestTrace> {
    let mut state = seed;
    (0..count)
        .map(|i| {
            let mut latencies_seconds = Vec::with_capacity(8);
            let mut failures = Vec::with_capacity(8);
            for attempt in 0..8 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let common = ((state >> 11) % 1000) as f64 / 1000.0;
                let tail = if common > 0.88 {
                    0.35 + common * 0.3
                } else {
                    0.025 + common * 0.08
                };
                let independent = ((state.rotate_left(19) >> 9) % 1000) as f64 / 1000.0;
                latencies_seconds.push(if attempt > 0 {
                    tail * (0.55 + independent * 0.9)
                } else {
                    tail
                });
                failures.push(independent < 0.08);
            }
            RequestTrace {
                arrival_seconds: i as f64 * 0.001,
                trace: Trace {
                    latencies_seconds,
                    failures,
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy {
            deadline_seconds: 0.2,
            max_attempts: 3,
            backoff: Backoff {
                base_seconds: 0.01,
                multiplier: 2.0,
                max_seconds: 0.04,
            },
            jitter_seed: 9,
            max_concurrent_hedges: 2,
            request_budget: 3,
            total_budget: 100,
            hedge_delay_seconds: 0.02,
        }
    }
    fn req(latencies: &[f64], failures: &[bool]) -> RequestTrace {
        RequestTrace {
            arrival_seconds: 0.0,
            trace: Trace {
                latencies_seconds: latencies.into(),
                failures: failures.into(),
            },
        }
    }

    #[test]
    fn retry_and_hedging_are_deterministic_and_within_budgets() {
        let policy = policy();
        let requests = seeded_scenario(42, 500);
        let first = compare(&policy, &requests).unwrap();
        let second = compare(&policy, &requests).unwrap();
        assert_eq!(first, second);
        assert!(first.retry.attempts <= requests.len() * policy.request_budget);
        assert!(first.hedge.attempts <= requests.len() * policy.request_budget);
        assert!(first.retry.success_rate > 0.0);
        assert!(first.hedge.attempt_amplification > 0.0);
    }

    #[test]
    fn hedge_cancels_loser_and_retry_propagates_deadline() {
        let p = policy();
        let fast_win = req(&[0.1, 0.01], &[false, false]);
        let hedge = simulate(&p, &[fast_win], Strategy::Hedge).unwrap();
        assert_eq!(hedge.successes, 1);
        assert_eq!(hedge.cancelled_attempts, 1);
        let impossible = req(&[0.3, 0.01], &[true, false]);
        let retry = simulate(&p, &[impossible], Strategy::Retry).unwrap();
        assert_eq!(retry.successes, 0);
        assert_eq!(retry.attempts, 1);
        assert_eq!(retry.deadline_exhaustions, 1);
    }

    #[test]
    fn global_budget_is_shared_across_requests() {
        let mut p = policy();
        p.total_budget = 1;
        let reqs = vec![req(&[0.3], &[true]), req(&[0.01], &[false])];
        let result = simulate(&p, &reqs, Strategy::Retry).unwrap();
        assert_eq!(result.attempts, 1);
        assert_eq!(result.budget_denials, 1);
    }

    #[test]
    fn hedge_slot_waits_for_completion_and_deadline_is_inclusive() {
        let mut p = policy();
        p.max_concurrent_hedges = 1;
        p.hedge_delay_seconds = 0.01;
        p.deadline_seconds = 0.1;
        let request = req(&[0.04, 0.01], &[true, false]);
        let result = simulate(&p, &[request], Strategy::Hedge).unwrap();
        assert_eq!(result.attempts, 2);
        assert_eq!(result.successes, 1);
        assert_eq!(result.p50_seconds, 0.05);

        let boundary = req(&[0.1], &[false]);
        let result = simulate(&p, &[boundary], Strategy::Retry).unwrap();
        assert_eq!(result.successes, 1);
        assert_eq!(result.p50_seconds, p.deadline_seconds);
    }

    #[test]
    fn simulation_rejects_non_finite_times() {
        let p = policy();
        let bad = req(&[f64::NAN], &[false]);
        assert!(simulate(&p, &[bad], Strategy::Retry).is_err());
    }
}
