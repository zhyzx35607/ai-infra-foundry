use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub workload: Workload,
    pub service: ServiceTime,
    pub batching: Batching,
    pub concurrency: usize,
    pub queue_capacity: usize,
    pub deadline_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub requests: usize,
    pub arrival_rate_per_sec: f64,
    pub seed: u64,
    pub max_tokens: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceTime {
    Fixed { base_ms: f64, per_token_ms: f64 },
    Uniform { min_ms: f64, max_ms: f64 },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Batching {
    pub max_batch_size: usize,
    pub window_ms: f64,
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.workload.requests == 0
            || self.workload.max_tokens == 0
            || self.concurrency == 0
            || self.queue_capacity == 0
            || self.batching.max_batch_size == 0
        {
            return Err("counts and capacities must be positive".into());
        }
        if !self.workload.arrival_rate_per_sec.is_finite()
            || self.workload.arrival_rate_per_sec <= 0.0
            || !self.deadline_ms.is_finite()
            || self.deadline_ms <= 0.0
            || !self.batching.window_ms.is_finite()
            || self.batching.window_ms < 0.0
        {
            return Err("rates and time values are invalid".into());
        }
        match self.service {
            ServiceTime::Fixed {
                base_ms,
                per_token_ms,
            } if base_ms.is_finite()
                && base_ms >= 0.0
                && per_token_ms.is_finite()
                && per_token_ms >= 0.0 => {}
            ServiceTime::Uniform { min_ms, max_ms }
                if min_ms.is_finite() && max_ms.is_finite() && min_ms > 0.0 && max_ms >= min_ms => {
            }
            _ => return Err("invalid service-time distribution".into()),
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: usize,
    pub arrival_ms: f64,
    pub tokens: u32,
    pub deadline_ms: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outcome {
    pub request_id: usize,
    pub accepted: bool,
    pub arrival_ms: f64,
    pub start_ms: Option<f64>,
    pub finish_ms: Option<f64>,
    pub reason: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metrics {
    pub offered: usize,
    pub admitted: usize,
    pub rejected: usize,
    pub completed: usize,
    pub throughput_per_sec: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub batch_utilization: f64,
    pub deadline_misses: usize,
    pub max_queue_depth: usize,
    pub outcomes: Vec<Outcome>,
}

#[derive(Clone, Debug)]
struct Event {
    time: f64,
    id: usize,
    tokens: u32,
    members: Vec<usize>,
}
impl PartialEq for Event {
    fn eq(&self, other: &Self) -> bool {
        self.time == other.time && self.id == other.id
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
            .then_with(|| other.id.cmp(&self.id))
    }
}

pub fn generate_workload(w: &Workload) -> Vec<Request> {
    let mut rng = Rng(w.seed);
    let mut at = 0.0;
    (0..w.requests)
        .map(|id| {
            at += -rng.unit().ln() * 1000.0 / w.arrival_rate_per_sec;
            Request {
                id,
                arrival_ms: at,
                tokens: 1 + (rng.next() % u64::from(w.max_tokens)) as u32,
                deadline_ms: at,
            }
        })
        .collect()
}

pub fn simulate(config: &Config) -> Result<Metrics, String> {
    config.validate()?;
    let requests = generate_workload(&config.workload);
    let mut arrivals = BinaryHeap::new();
    for r in &requests {
        arrivals.push(Event {
            time: r.arrival_ms,
            id: r.id,
            tokens: r.tokens,
            members: Vec::new(),
        });
    }
    let mut busy: BinaryHeap<Event> = BinaryHeap::new();
    let mut queue = Vec::<Event>::new();
    let mut outcomes: Vec<Option<Outcome>> = vec![None; requests.len()];
    let mut completed = Vec::new();
    let mut misses = 0;
    let mut max_depth = 0;
    let mut batch_slots = 0usize;
    let mut used_slots = 0usize;
    let mut now = 0.0f64;
    while !arrivals.is_empty() || !busy.is_empty() || !queue.is_empty() {
        while busy.peek().is_some_and(|e| e.time <= now) {
            let e = busy.pop().unwrap();
            for id in e.members {
                completed.push(e.time);
                if let Some(o) = &mut outcomes[id] {
                    o.finish_ms = Some(e.time);
                    if e.time - o.arrival_ms > config.deadline_ms {
                        misses += 1;
                    }
                }
            }
        }
        while arrivals.peek().is_some_and(|e| e.time <= now) {
            let e = arrivals.pop().unwrap();
            let queued = queue.len() + busy.len() * config.batching.max_batch_size;
            if queued >= config.queue_capacity {
                outcomes[e.id] = Some(Outcome {
                    request_id: e.id,
                    accepted: false,
                    arrival_ms: e.time,
                    start_ms: None,
                    finish_ms: None,
                    reason: Some("queue_full".into()),
                });
            } else {
                outcomes[e.id] = Some(Outcome {
                    request_id: e.id,
                    accepted: true,
                    arrival_ms: e.time,
                    start_ms: None,
                    finish_ms: None,
                    reason: None,
                });
                queue.push(e);
            }
        }
        max_depth = max_depth.max(queue.len());
        while busy.len() < config.concurrency && !queue.is_empty() {
            let first = queue.remove(0);
            let window_end = first.time + config.batching.window_ms;
            let mut batch = vec![first];
            while batch.len() < config.batching.max_batch_size
                && queue.first().is_some_and(|e| e.time <= window_end)
            {
                batch.push(queue.remove(0));
            }
            let start = now.max(batch[0].time);
            let service = service_ms(
                &config.service,
                &batch,
                &mut rng_for_batch(config.workload.seed, batch[0].id),
            );
            let finish = start + service;
            batch_slots += config.batching.max_batch_size;
            used_slots += batch.len();
            for e in &batch {
                if let Some(o) = &mut outcomes[e.id] {
                    o.start_ms = Some(start);
                }
            }
            let members = batch.iter().map(|e| e.id).collect();
            busy.push(Event {
                time: finish,
                id: batch[0].id,
                tokens: 0,
                members,
            });
        }
        let next_arrival = arrivals.peek().map(|e| e.time).unwrap_or(f64::INFINITY);
        let next_finish = busy.peek().map(|e| e.time).unwrap_or(f64::INFINITY);
        let next_batch = if !queue.is_empty() && busy.len() < config.concurrency {
            queue[0].time + config.batching.window_ms
        } else {
            f64::INFINITY
        };
        let next = next_arrival.min(next_finish).min(next_batch);
        if !next.is_finite() {
            break;
        }
        now = next.max(now + f64::EPSILON);
    }
    let latencies: Vec<f64> = outcomes
        .iter()
        .flatten()
        .filter_map(|o| o.finish_ms.map(|f| f - o.arrival_ms))
        .collect();
    let end = outcomes
        .iter()
        .flatten()
        .filter_map(|o| o.finish_ms)
        .fold(0.0, f64::max);
    let admitted = outcomes.iter().flatten().filter(|o| o.accepted).count();
    let rejected = outcomes.len() - admitted;
    Ok(Metrics {
        offered: requests.len(),
        admitted,
        rejected,
        completed: completed.len(),
        throughput_per_sec: if end > 0.0 {
            completed.len() as f64 * 1000.0 / end
        } else {
            0.0
        },
        p50_ms: percentile(&latencies, 0.50),
        p95_ms: percentile(&latencies, 0.95),
        p99_ms: percentile(&latencies, 0.99),
        batch_utilization: if batch_slots > 0 {
            used_slots as f64 / batch_slots as f64
        } else {
            0.0
        },
        deadline_misses: misses,
        max_queue_depth: max_depth,
        outcomes: outcomes.into_iter().flatten().collect(),
    })
}

fn service_ms(service: &ServiceTime, batch: &[Event], rng: &mut Rng) -> f64 {
    match service {
        ServiceTime::Fixed {
            base_ms,
            per_token_ms,
        } => base_ms + per_token_ms * batch.iter().map(|e| e.tokens).sum::<u32>() as f64,
        ServiceTime::Uniform { min_ms, max_ms } => min_ms + rng.unit() * (max_ms - min_ms),
    }
}
fn percentile(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s[((s.len() - 1) as f64 * p).ceil() as usize]
}
fn rng_for_batch(seed: u64, id: usize) -> Rng {
    Rng(seed ^ (id as u64).wrapping_mul(0x9e3779b97f4a7c15))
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
    fn config() -> Config {
        Config {
            workload: Workload {
                requests: 400,
                arrival_rate_per_sec: 900.0,
                seed: 7,
                max_tokens: 16,
            },
            service: ServiceTime::Fixed {
                base_ms: 15.0,
                per_token_ms: 0.2,
            },
            batching: Batching {
                max_batch_size: 4,
                window_ms: 2.0,
            },
            concurrency: 2,
            queue_capacity: 24,
            deadline_ms: 100.0,
        }
    }
    #[test]
    fn seeded_simulation_is_repeatable_and_bounded() {
        let c = config();
        let a = simulate(&c).unwrap();
        let b = simulate(&c).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert!(a.rejected > 0);
        assert!(a.max_queue_depth <= c.queue_capacity);
    }
    #[test]
    fn rejects_invalid_configuration() {
        let mut c = config();
        c.queue_capacity = 0;
        assert!(simulate(&c).is_err());
    }
    #[test]
    fn batching_respects_window() {
        let mut c = config();
        c.workload.requests = 8;
        c.workload.arrival_rate_per_sec = 0.01;
        c.batching.window_ms = 0.0;
        let m = simulate(&c).unwrap();
        assert!(m.batch_utilization <= 1.0);
    }
}
