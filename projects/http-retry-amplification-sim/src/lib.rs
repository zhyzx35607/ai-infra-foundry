use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub seed: u64,
    pub requests: u64,
    pub arrival_interval: u64,
    pub service: ServiceTime,
    pub failures: FailureModel,
    pub deadline: u64,
    pub capacity: usize,
    pub policies: Vec<Policy>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceTime {
    Fixed { duration: u64 },
    Uniform { min: u64, max: u64 },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FailureModel {
    pub probability: f64,
    pub burst: Option<FailureBurst>,
    pub retryable_statuses: BTreeSet<u16>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FailureBurst {
    pub start: u64,
    pub end: u64,
    pub probability: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    pub max_attempts: u32,
    pub retry_budget: u64,
    pub backoff: u64,
    pub jitter: u64,
    pub hedge_after: Option<u64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub logical_requests: u64,
    pub succeeded: u64,
    pub deadline_misses: u64,
    pub success_rate: f64,
    pub p50_latency: u64,
    pub p95_latency: u64,
    pub p99_latency: u64,
    pub attempts: u64,
    pub attempts_per_request: f64,
    pub peak_concurrent_load: usize,
    pub canceled_hedges: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Kind {
    Arrival,
    Finish,
    Hedge,
    Retry,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Event {
    at: u64,
    kind: Kind,
    seq: u64,
    logical: u64,
    attempt: u32,
    failed: bool,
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
        (self.next() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

pub fn run(s: &Scenario, p: &Policy) -> Metrics {
    let mut rng = Rng(s.seed.max(1));
    let mut q = BinaryHeap::new();
    let mut seq = 0;
    for id in 0..s.requests {
        q.push(Reverse(Event {
            at: id.saturating_mul(s.arrival_interval),
            kind: Kind::Arrival,
            seq,
            logical: id,
            attempt: 1,
            failed: false,
        }));
        seq += 1;
    }
    let mut done = vec![false; s.requests as usize];
    let mut active = vec![0u32; s.requests as usize];
    let mut retries = 0u64;
    let mut inflight = 0usize;
    let mut metrics = Metrics {
        logical_requests: s.requests,
        ..Metrics::default()
    };
    let mut latencies = Vec::new();
    while let Some(Reverse(e)) = q.pop() {
        if e.at > s.deadline {
            continue;
        }
        let idx = e.logical as usize;
        match e.kind {
            Kind::Arrival | Kind::Retry | Kind::Hedge => {
                if done[idx] {
                    if e.kind == Kind::Hedge {
                        metrics.canceled_hedges += 1;
                    }
                    continue;
                }
                if e.kind == Kind::Retry && retries >= p.retry_budget {
                    continue;
                }
                if e.kind == Kind::Retry {
                    retries += 1;
                }
                active[idx] += 1;
                inflight += 1;
                metrics.attempts += 1;
                metrics.peak_concurrent_load = metrics.peak_concurrent_load.max(inflight);
                let service = match s.service {
                    ServiceTime::Fixed { duration } => duration,
                    ServiceTime::Uniform { min, max } => {
                        min + (rng.next() % (max.saturating_sub(min).saturating_add(1).max(1)))
                    }
                };
                let prob = s
                    .failures
                    .burst
                    .as_ref()
                    .filter(|b| e.at >= b.start && e.at < b.end)
                    .map_or(s.failures.probability, |b| b.probability);
                let failed = rng.unit() < prob;
                q.push(Reverse(Event {
                    at: e.at.saturating_add(service),
                    kind: Kind::Finish,
                    seq,
                    logical: e.logical,
                    attempt: e.attempt,
                    failed,
                }));
                seq += 1;
                if let (Kind::Arrival, Some(delay)) = (e.kind, p.hedge_after) {
                    let h = e.at.saturating_add(delay);
                    if h <= s.deadline {
                        q.push(Reverse(Event {
                            at: h,
                            kind: Kind::Hedge,
                            seq,
                            logical: e.logical,
                            attempt: e.attempt + 1,
                            failed: false,
                        }));
                        seq += 1;
                    }
                }
                if failed && e.attempt < p.max_attempts && retries < p.retry_budget {
                    let jitter = if p.jitter == 0 {
                        0
                    } else {
                        rng.next() % (p.jitter + 1)
                    };
                    let at = e.at.saturating_add(p.backoff).saturating_add(jitter);
                    if at <= s.deadline {
                        q.push(Reverse(Event {
                            at,
                            kind: Kind::Retry,
                            seq,
                            logical: e.logical,
                            attempt: e.attempt + 1,
                            failed: false,
                        }));
                        seq += 1;
                    }
                }
                let _ = failed;
            }
            Kind::Finish => {
                inflight = inflight.saturating_sub(1);
                active[idx] = active[idx].saturating_sub(1);
                if !e.failed && !done[idx] {
                    done[idx] = true;
                    metrics.succeeded += 1;
                    latencies
                        .push(e.at.saturating_sub(e.logical.saturating_mul(s.arrival_interval)));
                }
            }
        }
    }
    metrics.deadline_misses = s.requests - metrics.succeeded;
    metrics.success_rate = ratio(metrics.succeeded, s.requests);
    metrics.attempts_per_request = ratio(metrics.attempts, s.requests);
    latencies.sort_unstable();
    metrics.p50_latency = percentile(&latencies, 50);
    metrics.p95_latency = percentile(&latencies, 95);
    metrics.p99_latency = percentile(&latencies, 99);
    metrics
}
fn ratio(a: u64, b: u64) -> f64 {
    if b == 0 {
        0.0
    } else {
        a as f64 / b as f64
    }
}
fn percentile(v: &[u64], p: usize) -> u64 {
    if v.is_empty() {
        0
    } else {
        v[((v.len() - 1) * p / 100).min(v.len() - 1)]
    }
}

pub fn run_cli(args: &[String], input: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let s: Scenario = serde_json::from_str(input)?;
    let mut out = Vec::new();
    for p in &s.policies {
        out.push(serde_json::to_string(&serde_json::json!({"schema_version":1,"seed":s.seed,"policy":p.name,"metrics":run(&s,p)}))?);
    }
    if args.iter().any(|a| a == "--pretty") { /* stable JSON remains one row per policy */ }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario() -> Scenario {
        Scenario {
            seed: 5,
            requests: 50,
            arrival_interval: 1,
            service: ServiceTime::Fixed { duration: 2 },
            failures: FailureModel {
                probability: 0.0,
                burst: None,
                retryable_statuses: [500, 502, 503, 504].into_iter().collect(),
            },
            deadline: 100,
            capacity: 10,
            policies: vec![],
        }
    }
    #[test]
    fn seeded_run_is_reproducible() {
        let s = scenario();
        let p = Policy {
            name: "base".into(),
            max_attempts: 3,
            retry_budget: 10,
            backoff: 1,
            jitter: 2,
            hedge_after: None,
        };
        assert_eq!(run(&s, &p), run(&s, &p));
    }
    #[test]
    fn bounded_attempts_hold_during_failure_burst() {
        let mut s = scenario();
        s.requests = 20;
        s.failures.probability = 1.0;
        let p = Policy {
            name: "bounded".into(),
            max_attempts: 2,
            retry_budget: 100,
            backoff: 1,
            jitter: 0,
            hedge_after: None,
        };
        let m = run(&s, &p);
        assert!(m.attempts <= 40);
    }
    #[test]
    fn deadline_limits_attempt_launches() {
        let mut s = scenario();
        s.deadline = 1;
        s.failures.probability = 1.0;
        let p = Policy {
            name: "late".into(),
            max_attempts: 4,
            retry_budget: 20,
            backoff: 10,
            jitter: 0,
            hedge_after: None,
        };
        assert_eq!(run(&s, &p).attempts, 2);
    }
}
