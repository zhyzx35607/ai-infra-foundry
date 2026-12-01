use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub arrival: u64,
    pub prompt_tokens: u32,
    pub decode_tokens: u32,
    #[serde(default)]
    pub priority: i32,
    pub deadline: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    AgingPriority,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub max_sequences: usize,
    pub max_batch_tokens: u32,
    pub max_queue: usize,
    pub policy: Policy,
    pub aging_interval: u64,
    pub service_tokens_per_tick: u32,
    pub preempt_after: Option<u64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_sequences: 32,
            max_batch_tokens: 256,
            max_queue: 1024,
            policy: Policy::Fifo,
            aging_interval: 10,
            service_tokens_per_tick: 32,
            preempt_after: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    Prefill,
    Decode,
    Completed,
    Rejected,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metrics {
    pub arrived: u64,
    pub admitted: u64,
    pub rejected: u64,
    pub completed: u64,
    pub cancelled: u64,
    pub preemptions: u64,
    pub generated_tokens: u64,
    pub elapsed_ticks: u64,
    pub throughput: f64,
    pub queue_delay: f64,
    pub p50_latency: f64,
    pub p95_latency: f64,
    pub p99_latency: f64,
    pub batch_utilization: f64,
    pub max_batch_tokens_observed: u32,
}

#[derive(Clone)]
struct Active {
    request: Request,
    state: State,
    remaining: u32,
    queued_at: u64,
    admitted_at: u64,
    used: u32,
    last_service: u64,
}

pub struct Scheduler {
    config: Config,
    now: u64,
    active: HashMap<String, Active>,
    queued: Vec<String>,
    seen: HashSet<String>,
    latency: Vec<u64>,
    queue_delay: u64,
    completed: u64,
    rejected: u64,
    cancelled: u64,
    preemptions: u64,
    generated: u64,
    batch_ticks: u64,
    batch_tokens: u64,
    max_batch: u32,
    arrived: u64,
}

impl Scheduler {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            now: 0,
            active: HashMap::new(),
            queued: Vec::new(),
            seen: HashSet::new(),
            latency: Vec::new(),
            queue_delay: 0,
            completed: 0,
            rejected: 0,
            cancelled: 0,
            preemptions: 0,
            generated: 0,
            batch_ticks: 0,
            batch_tokens: 0,
            max_batch: 0,
            arrived: 0,
        }
    }
    pub fn now(&self) -> u64 {
        self.now
    }
    pub fn state(&self, id: &str) -> Option<State> {
        self.active.get(id).map(|a| a.state)
    }
    pub fn submit(&mut self, request: Request) -> bool {
        self.arrived += 1;
        let id = request.id.clone();
        let invalid = request.prompt_tokens == 0 || request.decode_tokens == 0;
        if self.seen.contains(&id) || invalid || self.queued.len() >= self.config.max_queue {
            self.rejected += 1;
            return false;
        }
        self.seen.insert(id.clone());
        self.queued.push(id.clone());
        self.active.insert(
            id,
            Active {
                remaining: request.prompt_tokens,
                request,
                state: State::Queued,
                queued_at: self.now,
                admitted_at: self.now,
                used: 0,
                last_service: self.now,
            },
        );
        true
    }
    pub fn cancel(&mut self, id: &str) -> bool {
        if let Some(a) = self.active.get_mut(id) {
            if matches!(a.state, State::Queued | State::Prefill | State::Decode) {
                a.state = State::Cancelled;
                self.queued.retain(|q| q != id);
                self.cancelled += 1;
                return true;
            }
        }
        false
    }
    fn admit(&mut self) {
        let mut candidates = self.queued.clone();
        if self.config.policy == Policy::AgingPriority {
            candidates.sort_by_key(|id| {
                let a = &self.active[id];
                let age = self.now.saturating_sub(a.queued_at) / self.config.aging_interval.max(1);
                (
                    -(a.request.priority as i64 + age.min(i64::MAX as u64) as i64),
                    a.queued_at,
                )
            });
        }
        let slots = self.config.max_sequences.saturating_sub(
            self.active
                .values()
                .filter(|a| matches!(a.state, State::Prefill | State::Decode))
                .count(),
        );
        for id in candidates.into_iter().take(slots) {
            if let Some(a) = self.active.get_mut(&id) {
                a.state = State::Prefill;
                self.queue_delay += self.now.saturating_sub(a.queued_at);
                self.queued.retain(|q| q != &id);
            }
        }
    }
    pub fn tick(&mut self) {
        self.admit();
        let mut ids: Vec<String> = self
            .active
            .iter()
            .filter(|(_, a)| matches!(a.state, State::Prefill | State::Decode))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort_by(|a, b| {
            let aa = &self.active[a];
            let bb = &self.active[b];
            let pa = if self.config.policy == Policy::AgingPriority {
                aa.request.priority as i64
                    + (self.now - aa.queued_at) as i64 / self.config.aging_interval.max(1) as i64
            } else {
                0
            };
            let pb = if self.config.policy == Policy::AgingPriority {
                bb.request.priority as i64
                    + (self.now - bb.queued_at) as i64 / self.config.aging_interval.max(1) as i64
            } else {
                0
            };
            pb.cmp(&pa)
                .then_with(|| aa.admitted_at.cmp(&bb.admitted_at))
        });
        let mut budget = self.config.max_batch_tokens;
        for id in ids {
            let Some(a) = self.active.get_mut(&id) else {
                continue;
            };
            if a.request.deadline.is_some_and(|d| d <= self.now) {
                a.state = State::Cancelled;
                self.cancelled += 1;
                continue;
            }
            if budget == 0 {
                break;
            }
            let share = self.config.service_tokens_per_tick.max(1).min(budget);
            let amount = if a.state == State::Decode {
                1
            } else {
                a.remaining.min(share)
            };
            if a.state == State::Decode {
                a.remaining -= 1;
            } else {
                a.remaining -= amount;
            }
            budget -= amount;
            a.used = a.used.saturating_add(amount);
            a.last_service = self.now;
            if a.remaining == 0 {
                if a.state == State::Prefill {
                    a.state = State::Decode;
                    a.remaining = a.request.decode_tokens;
                } else {
                    a.state = State::Completed;
                    self.completed += 1;
                    self.generated += a.request.decode_tokens as u64;
                    self.latency
                        .push(self.now.saturating_add(1).saturating_sub(a.admitted_at));
                }
            }
        }
        let used = self.config.max_batch_tokens - budget;
        if used > 0 {
            self.batch_ticks += 1;
            self.batch_tokens += used as u64;
            self.max_batch = self.max_batch.max(used);
        }
        if let Some(age) = self.config.preempt_after {
            let to_preempt: Vec<String> = self
                .active
                .iter()
                .filter(|(_, a)| {
                    matches!(a.state, State::Prefill | State::Decode)
                        && self.now.saturating_sub(a.last_service) > age
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in to_preempt {
                if let Some(a) = self.active.get_mut(&id) {
                    a.state = State::Queued;
                    a.queued_at = self.now;
                }
                self.queued.push(id);
                self.preemptions += 1;
            }
        }
        self.now += 1;
    }
    pub fn is_idle(&self) -> bool {
        self.queued.is_empty()
            && !self
                .active
                .values()
                .any(|a| matches!(a.state, State::Prefill | State::Decode))
    }
    pub fn metrics(&self) -> Metrics {
        let mut lat = self.latency.clone();
        lat.sort_unstable();
        let percentile = |p: f64| -> f64 {
            if lat.is_empty() {
                0.0
            } else {
                lat[((lat.len() - 1) as f64 * p).ceil() as usize] as f64
            }
        };
        Metrics {
            arrived: self.arrived,
            admitted: self.seen.len() as u64,
            rejected: self.rejected,
            completed: self.completed,
            cancelled: self.cancelled,
            preemptions: self.preemptions,
            generated_tokens: self.generated,
            elapsed_ticks: self.now,
            throughput: if self.now == 0 {
                0.0
            } else {
                self.completed as f64 / self.now as f64
            },
            queue_delay: if self.seen.is_empty() {
                0.0
            } else {
                self.queue_delay as f64 / self.seen.len() as f64
            },
            p50_latency: percentile(0.50),
            p95_latency: percentile(0.95),
            p99_latency: percentile(0.99),
            batch_utilization: if self.batch_ticks == 0 || self.config.max_batch_tokens == 0 {
                0.0
            } else {
                self.batch_tokens as f64
                    / (self.batch_ticks * self.config.max_batch_tokens as u64) as f64
            },
            max_batch_tokens_observed: self.max_batch,
        }
    }
}

#[derive(Deserialize)]
pub struct Scenario {
    pub requests: Vec<Request>,
    #[serde(default)]
    pub config: ScenarioConfig,
}
#[derive(Deserialize, Default)]
pub struct ScenarioConfig {
    pub max_sequences: Option<usize>,
    pub max_batch_tokens: Option<u32>,
    pub max_queue: Option<usize>,
    pub policy: Option<Policy>,
    pub aging_interval: Option<u64>,
    pub service_tokens_per_tick: Option<u32>,
    pub preempt_after: Option<u64>,
}
pub fn simulate(scenario: Scenario) -> Metrics {
    let c = scenario.config;
    let mut scheduler = Scheduler::new(Config {
        max_sequences: c.max_sequences.unwrap_or(32),
        max_batch_tokens: c.max_batch_tokens.unwrap_or(256),
        max_queue: c.max_queue.unwrap_or(1024),
        policy: c.policy.unwrap_or(Policy::Fifo),
        aging_interval: c.aging_interval.unwrap_or(10),
        service_tokens_per_tick: c.service_tokens_per_tick.unwrap_or(32),
        preempt_after: c.preempt_after,
    });
    let mut requests = scenario.requests;
    requests.sort_by_key(|r| r.arrival);
    let mut next = 0;
    let end = requests.last().map_or(0, |r| r.arrival);
    while next < requests.len() || !scheduler.is_idle() {
        while next < requests.len() && requests[next].arrival <= scheduler.now() {
            scheduler.submit(requests[next].clone());
            next += 1;
        }
        scheduler.tick();
        if scheduler.now() > end.saturating_add(1_000_000) {
            break;
        }
    }
    scheduler.metrics()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn respects_batch_budget_and_completes_both_stages() {
        let mut s = Scheduler::new(Config {
            max_sequences: 4,
            max_batch_tokens: 4,
            service_tokens_per_tick: 4,
            ..Config::default()
        });
        assert!(s.submit(Request {
            id: "a".into(),
            arrival: 0,
            prompt_tokens: 3,
            decode_tokens: 2,
            priority: 0,
            deadline: None
        }));
        s.tick();
        s.tick();
        s.tick();
        assert_eq!(s.metrics().max_batch_tokens_observed, 3);
        assert_eq!(s.metrics().completed, 1);
    }
    #[test]
    fn cancellation_removes_queued_request() {
        let mut s = Scheduler::new(Config::default());
        assert!(s.submit(Request {
            id: "a".into(),
            arrival: 0,
            prompt_tokens: 1,
            decode_tokens: 1,
            priority: 0,
            deadline: None
        }));
        assert!(s.cancel("a"));
        assert!(s.is_idle());
    }
}
