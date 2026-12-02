use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub seed: u64,
    pub requests: usize,
    pub deadline_ms: u64,
    pub servers: usize,
    pub capacity: usize,
    pub latency_mean_ms: u64,
    pub failure_rate: f64,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Jitter {
    #[default]
    None,
    Full,
    Equal,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    #[serde(default)]
    pub max_retries: usize,
    #[serde(default)]
    pub base_backoff_ms: u64,
    #[serde(default)]
    pub max_backoff_ms: u64,
    #[serde(default)]
    pub jitter: Jitter,
    #[serde(default = "one")]
    pub retry_budget: f64,
    #[serde(default)]
    pub idempotent: bool,
    #[serde(default)]
    pub hedge_after_ms: Option<u64>,
}
fn one() -> f64 {
    1.0
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub policy: String,
    pub requests: usize,
    pub success: usize,
    pub deadline_success_rate: f64,
    pub p50_ms: u64,
    pub p95_ms: u64,
    pub p99_ms: u64,
    pub amplification: f64,
    pub attempts: usize,
    pub failures: usize,
    pub transient_failures: usize,
    pub deadline_failures: usize,
    pub queue_wait_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Event {
    time: u64,
    seq: u64,
    request: usize,
    attempt: usize,
    kind: u8,
    failed: bool,
}
impl Ord for Event {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        let priority = |k| match k {
            2 => 0,
            1 => 1,
            _ => 2,
        };
        (self.time, priority(self.kind), self.seq).cmp(&(o.time, priority(o.kind), o.seq))
    }
}
impl PartialOrd for Event {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
#[derive(Clone)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / ((1u64 << 53) as f64)
    }
    fn exp(&mut self, m: u64) -> u64 {
        if m == 0 {
            0
        } else {
            ((-(1.0 - self.unit()).ln()) * m as f64).ceil().max(1.0) as u64
        }
    }
}

pub fn simulate(s: &Scenario, p: &Policy) -> Result<Report, String> {
    if s.requests == 0
        || s.servers == 0
        || s.capacity == 0
        || s.deadline_ms == 0
        || s.latency_mean_ms == 0
    {
        return Err(
            "requests, servers, capacity, deadline_ms, and latency_mean_ms must be positive".into(),
        );
    }
    if !s.failure_rate.is_finite() || !(0.0..=1.0).contains(&s.failure_rate) {
        return Err("failure_rate must be between 0 and 1".into());
    }
    if !p.retry_budget.is_finite() || p.retry_budget < 0.0 {
        return Err("retry_budget must be finite and nonnegative".into());
    }
    let mut rng = Rng(s.seed);
    let mut events = BinaryHeap::<Reverse<Event>>::new();
    let mut seq = 0u64;
    let mut finish = vec![None::<u64>; s.requests];
    let mut retry_count = vec![0usize; s.requests];
    let mut server_free = vec![0u64; s.servers];
    for r in 0..s.requests {
        events.push(Reverse(Event {
            time: 0,
            seq,
            request: r,
            attempt: 0,
            kind: 0,
            failed: false,
        }));
        seq += 1;
        events.push(Reverse(Event {
            time: s.deadline_ms,
            seq,
            request: r,
            attempt: 0,
            kind: 2,
            failed: false,
        }));
        seq += 1;
    }
    let cap = (s.requests as f64 * p.retry_budget).floor() as usize;
    let mut extra = 0usize;
    let mut attempts = 0usize;
    let mut failures = 0usize;
    let mut queue_wait = 0u64;
    while let Some(Reverse(e)) = events.pop() {
        if finish[e.request].is_some() {
            continue;
        }
        match e.kind {
            2 => finish[e.request] = Some(s.deadline_ms),
            1 => {
                if e.failed {
                    failures += 1;
                    if p.idempotent && e.attempt < p.max_retries && extra < cap {
                        retry_count[e.request] += 1;
                        let exp = e.attempt.min(63);
                        let raw = p.base_backoff_ms.saturating_mul(1u64 << exp);
                        let back = if p.max_backoff_ms == 0 {
                            raw
                        } else {
                            raw.min(p.max_backoff_ms)
                        };
                        let delay = match p.jitter {
                            Jitter::None => back,
                            Jitter::Full => {
                                if back == 0 {
                                    0
                                } else {
                                    rng.next() % (back + 1)
                                }
                            }
                            Jitter::Equal => {
                                back / 2
                                    + if back / 2 == 0 {
                                        0
                                    } else {
                                        rng.next() % (back / 2 + 1)
                                    }
                            }
                        };
                        events.push(Reverse(Event {
                            time: e.time.saturating_add(delay),
                            seq,
                            request: e.request,
                            attempt: e.attempt + 1,
                            kind: 0,
                            failed: false,
                        }));
                        seq += 1;
                    }
                } else {
                    finish[e.request] = Some(e.time);
                }
            }
            _ => {
                if e.attempt > 0 && extra >= cap {
                    continue;
                }
                if e.attempt > 0 {
                    extra += 1
                }
                attempts += 1;
                let server = server_free
                    .iter()
                    .enumerate()
                    .min_by_key(|(i, t)| (**t, *i))
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                let start = server_free[server].max(e.time);
                queue_wait = queue_wait.saturating_add(start - e.time);
                let done = start.saturating_add(rng.exp(s.latency_mean_ms));
                server_free[server] = done;
                let failed = rng.unit() < s.failure_rate;
                events.push(Reverse(Event {
                    time: done,
                    seq,
                    request: e.request,
                    attempt: e.attempt,
                    kind: 1,
                    failed,
                }));
                seq += 1;
                if e.attempt == 0 {
                    if let Some(h) = p.hedge_after_ms {
                        if p.idempotent && h < s.deadline_ms && extra < cap {
                            events.push(Reverse(Event {
                                time: e.time.saturating_add(h),
                                seq,
                                request: e.request,
                                attempt: 1,
                                kind: 0,
                                failed: false,
                            }));
                            seq += 1;
                        }
                    }
                }
            }
        }
    }
    let success = finish
        .iter()
        .filter(|x| x.is_some_and(|t| t < s.deadline_ms))
        .count();
    let mut lat: Vec<u64> = finish
        .into_iter()
        .map(|x| x.unwrap_or(s.deadline_ms))
        .collect();
    lat.sort_unstable();
    let pct = |n: usize| {
        lat[(n * lat.len())
            .div_ceil(100)
            .saturating_sub(1)
            .min(lat.len() - 1)]
    };
    Ok(Report {
        policy: p.name.clone(),
        requests: s.requests,
        success,
        deadline_success_rate: success as f64 / s.requests as f64,
        p50_ms: pct(50),
        p95_ms: pct(95),
        p99_ms: pct(99),
        amplification: attempts as f64 / s.requests as f64,
        attempts,
        failures,
        transient_failures: failures,
        deadline_failures: s.requests - success,
        queue_wait_ms: queue_wait,
    })
}
pub fn compare(s: &Scenario, policies: &[Policy]) -> Result<Vec<Report>, String> {
    policies.iter().map(|p| simulate(s, p)).collect()
}
pub fn parse_jsonl(input: &str) -> Result<(Scenario, Vec<Policy>), String> {
    let mut lines = input.lines().filter(|l| !l.trim().is_empty());
    let first = lines.next().ok_or("missing scenario JSON line")?;
    let mut v: serde_json::Value = serde_json::from_str(first).map_err(|e| e.to_string())?;
    if v.get("type").and_then(|x| x.as_str()) != Some("scenario") {
        return Err("first JSON line must have type=scenario".into());
    }
    v.as_object_mut().unwrap().remove("type");
    let s = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let mut ps = Vec::new();
    for line in lines {
        let mut v: serde_json::Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if v.get("type").and_then(|x| x.as_str()) != Some("policy") {
            return Err("policy lines must have type=policy".into());
        }
        v.as_object_mut().unwrap().remove("type");
        ps.push(serde_json::from_value(v).map_err(|e| e.to_string())?)
    }
    if ps.is_empty() {
        return Err("at least one policy is required".into());
    }
    Ok((s, ps))
}
