use serde::{Deserialize, Serialize};
use std::{cmp::Ordering, collections::BinaryHeap};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Distribution {
    Fixed { seconds: f64 },
    Uniform { min_seconds: f64, max_seconds: f64 },
    Exponential { mean_seconds: f64 },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Service {
    pub latency: Distribution,
    pub failure_probability: f64,
    pub capacity: usize,
    pub fanout: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub seed: u64,
    pub requests: usize,
    pub arrival_interval_seconds: f64,
    pub deadline_seconds: f64,
    pub services: Vec<Service>,
    pub max_attempts: usize,
    pub retry_budget: usize,
    pub backoff_seconds: f64,
    pub backoff_multiplier: f64,
    pub max_backoff_seconds: f64,
    pub jitter: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            seed: 7,
            requests: 1000,
            arrival_interval_seconds: 0.01,
            deadline_seconds: 1.0,
            services: vec![
                Service {
                    latency: Distribution::Exponential {
                        mean_seconds: 0.025,
                    },
                    failure_probability: 0.05,
                    capacity: 32,
                    fanout: 2,
                },
                Service {
                    latency: Distribution::Exponential { mean_seconds: 0.04 },
                    failure_probability: 0.05,
                    capacity: 16,
                    fanout: 0,
                },
            ],
            max_attempts: 3,
            retry_budget: 2,
            backoff_seconds: 0.01,
            backoff_multiplier: 2.0,
            max_backoff_seconds: 0.2,
            jitter: true,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Metrics {
    pub requests: usize,
    pub successes: usize,
    pub deadline_misses: usize,
    pub attempts: usize,
    pub retries: usize,
    pub queue_wait_seconds: f64,
    pub max_queue: usize,
    pub overload: bool,
    pub amplification: f64,
    pub success_rate: f64,
    pub latency_p50_seconds: f64,
    pub latency_p95_seconds: f64,
    pub latency_p99_seconds: f64,
    pub by_depth: Vec<DepthMetrics>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DepthMetrics {
    pub depth: usize,
    pub attempts: usize,
    pub failures: usize,
    pub successes: usize,
    pub amplification: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SweepPoint {
    pub failure_probability: f64,
    pub metrics: Metrics,
    pub overload_threshold: bool,
    pub retry_storm_threshold: bool,
}
#[derive(Clone, Debug)]
struct Event {
    time: f64,
    sequence: u64,
    request: usize,
    depth: usize,
    attempt: usize,
}
impl PartialEq for Event {
    fn eq(&self, other: &Self) -> bool {
        self.time.to_bits() == other.time.to_bits() && self.sequence == other.sequence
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
            .time
            .total_cmp(&self.time)
            .then_with(|| other.sequence.cmp(&self.sequence))
    }
}
fn random(seed: u64, a: u64, b: u64) -> u64 {
    let mut x = seed ^ a.wrapping_mul(0x9e3779b97f4a7c15) ^ b.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}
fn unit(seed: u64, a: u64, b: u64) -> f64 {
    (random(seed, a, b) as f64) / u64::MAX as f64
}
fn sample(d: &Distribution, seed: u64, req: u64, key: u64) -> anyhow::Result<f64> {
    let u = unit(seed, req, key).clamp(f64::EPSILON, 1.0 - f64::EPSILON);
    let v = match *d {
        Distribution::Fixed { seconds } => seconds,
        Distribution::Uniform {
            min_seconds,
            max_seconds,
        } => min_seconds + (max_seconds - min_seconds) * u,
        Distribution::Exponential { mean_seconds } => -mean_seconds * u.ln(),
    };
    if !v.is_finite() || v < 0.0 {
        anyhow::bail!("invalid latency distribution bounds")
    }
    Ok(v)
}
fn validate(c: &Config) -> anyhow::Result<()> {
    if c.requests == 0
        || c.services.is_empty()
        || !c.deadline_seconds.is_finite()
        || c.deadline_seconds <= 0.0
        || !c.arrival_interval_seconds.is_finite()
        || c.arrival_interval_seconds < 0.0
        || c.max_attempts == 0
        || !c.backoff_seconds.is_finite()
        || c.backoff_seconds < 0.0
        || !c.backoff_multiplier.is_finite()
        || c.backoff_multiplier < 1.0
        || !c.max_backoff_seconds.is_finite()
        || c.max_backoff_seconds < 0.0
    {
        anyhow::bail!("invalid simulation configuration")
    }
    for s in &c.services {
        if s.capacity == 0
            || !s.failure_probability.is_finite()
            || !(0.0..=1.0).contains(&s.failure_probability)
        {
            anyhow::bail!("invalid service capacity or failure probability")
        }
        match s.latency {
            Distribution::Fixed { seconds } if !seconds.is_finite() || seconds < 0.0 => {
                anyhow::bail!("invalid fixed latency")
            }
            Distribution::Uniform {
                min_seconds,
                max_seconds,
            } if !min_seconds.is_finite()
                || !max_seconds.is_finite()
                || min_seconds < 0.0
                || max_seconds < min_seconds =>
            {
                anyhow::bail!("invalid uniform latency")
            }
            Distribution::Exponential { mean_seconds }
                if !mean_seconds.is_finite() || mean_seconds < 0.0 =>
            {
                anyhow::bail!("invalid exponential latency")
            }
            _ => (),
        }
    }
    Ok(())
}
pub fn simulate(c: &Config) -> anyhow::Result<Metrics> {
    validate(c)?;
    let mut events = BinaryHeap::new();
    let mut seq = 0u64;
    for r in 0..c.requests {
        events.push(Event {
            time: r as f64 * c.arrival_interval_seconds,
            sequence: seq,
            request: r,
            depth: 0,
            attempt: 0,
        });
        seq += 1;
    }
    let mut queues = vec![Vec::<Event>::new(); c.services.len()];
    let mut active = vec![0usize; c.services.len()];
    let mut metrics = Metrics {
        requests: c.requests,
        ..Metrics::default()
    };
    let mut done = vec![false; c.requests];
    let mut starts = vec![0.0; c.requests];
    let mut durations = vec![0.0; c.requests];
    let mut attempted = vec![0usize; c.requests];
    let mut depth = vec![DepthMetrics::default(); c.services.len()];
    for (i, d) in depth.iter_mut().enumerate() {
        d.depth = i;
    }
    while let Some(e) = events.pop() {
        if e.depth >= c.services.len() || done[e.request] {
            continue;
        }
        let s = &c.services[e.depth];
        if active[e.depth] >= s.capacity {
            let queue_depth = e.depth;
            queues[queue_depth].push(e);
            metrics.max_queue = metrics.max_queue.max(queues[queue_depth].len());
            continue;
        }
        active[e.depth] += 1;
        let wait = 0.0;
        metrics.queue_wait_seconds += wait;
        metrics.attempts += 1;
        attempted[e.request] += 1;
        depth[e.depth].attempts += 1;
        let key = (e.depth as u64)
            .wrapping_mul(1_000_003)
            .wrapping_add(e.attempt as u64)
            .wrapping_mul(97)
            .wrapping_add(11);
        let lat = sample(&s.latency, c.seed, e.request as u64, key)?;
        let failed = unit(c.seed, e.request as u64, key + 1) < s.failure_probability;
        let finish = e.time + lat;
        active[e.depth] -= 1;
        if failed {
            depth[e.depth].failures += 1;
            let used = e.attempt;
            if used < c.max_attempts.saturating_sub(1) && used < c.retry_budget {
                metrics.retries += 1;
                let raw = (c.backoff_seconds * c.backoff_multiplier.powi(used.min(63) as i32))
                    .min(c.max_backoff_seconds);
                let delay = if c.jitter {
                    raw * unit(c.seed, e.request as u64, key + 2)
                } else {
                    raw
                };
                events.push(Event {
                    time: finish + delay,
                    sequence: seq,
                    request: e.request,
                    depth: e.depth,
                    attempt: e.attempt + 1,
                });
                seq += 1;
            } else {
                done[e.request] = true;
                metrics.deadline_misses += 1;
            }
        } else if e.depth + 1 < c.services.len() {
            depth[e.depth].successes += 1;
            for child in 0..s.fanout {
                events.push(Event {
                    time: finish,
                    sequence: seq,
                    request: e.request,
                    depth: e.depth + 1,
                    attempt: 0,
                });
                seq += 1;
                let _ = child;
            }
            if s.fanout == 0 {
                done[e.request] = true;
                metrics.successes += 1;
                durations[e.request] = finish - starts[e.request];
            }
        } else {
            depth[e.depth].successes += 1;
            done[e.request] = true;
            metrics.successes += 1;
            durations[e.request] = finish - starts[e.request];
        }
        if !done[e.request] && e.depth == 0 && e.attempt == 0 {
            starts[e.request] = e.time;
        }
        if let Some(next) = queues[e.depth].pop() {
            events.push(Event {
                time: e.time,
                sequence: seq,
                request: next.request,
                depth: next.depth,
                attempt: next.attempt,
            });
            seq += 1;
        }
    }
    let mut completed: Vec<f64> = durations.into_iter().filter(|v| *v > 0.0).collect();
    completed.sort_by(f64::total_cmp);
    let pct = |p: f64| {
        if completed.is_empty() {
            0.0
        } else {
            completed[((completed.len() - 1) as f64 * p).ceil() as usize]
        }
    };
    metrics.success_rate = metrics.successes as f64 / metrics.requests as f64;
    metrics.amplification = metrics.attempts as f64 / metrics.requests as f64;
    metrics.latency_p50_seconds = pct(0.50);
    metrics.latency_p95_seconds = pct(0.95);
    metrics.latency_p99_seconds = pct(0.99);
    metrics.overload = metrics.max_queue > 0 || metrics.deadline_misses * 2 > metrics.requests;
    for d in &mut depth {
        d.amplification = d.attempts as f64 / c.requests as f64;
    }
    metrics.by_depth = depth;
    Ok(metrics)
}
pub fn sweep(base: &Config, probabilities: &[f64]) -> anyhow::Result<Vec<SweepPoint>> {
    let mut out = Vec::new();
    for &p in probabilities {
        let mut c = base.clone();
        for s in &mut c.services {
            s.failure_probability = p;
        }
        let metrics = simulate(&c)?;
        let storm = metrics.amplification > base.max_attempts as f64 * 0.75;
        out.push(SweepPoint {
            failure_probability: p,
            overload_threshold: metrics.overload,
            retry_storm_threshold: storm,
            metrics,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retries_obey_budget_and_failures_amplify_attempts_deterministically() {
        let mut c = Config {
            requests: 64,
            arrival_interval_seconds: 0.0,
            ..Config::default()
        };
        c.services.truncate(1);
        c.services[0].fanout = 0;
        c.services[0].failure_probability = 1.0;
        c.max_attempts = 8;
        c.retry_budget = 2;
        let first = simulate(&c).unwrap();
        let second = simulate(&c).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert_eq!(first.attempts, c.requests * 3);
        assert!(first.attempts <= c.requests * (c.retry_budget + 1));
        assert!(first.amplification > 1.0);
    }
    #[test]
    fn seeded_sweep_is_repeatable_and_marks_failure_storm() {
        let mut c = Config {
            requests: 32,
            ..Config::default()
        };
        c.services.truncate(1);
        c.services[0].failure_probability = 0.0;
        let a = sweep(&c, &[0.0, 1.0]).unwrap();
        let b = sweep(&c, &[0.0, 1.0]).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        assert!(a[1].metrics.amplification > a[0].metrics.amplification);
        assert!(a[1].retry_storm_threshold);
    }
}
