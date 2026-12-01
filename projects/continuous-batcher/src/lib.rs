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
    #[serde(default)]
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
    pub active: u64,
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
    arrival: u64,
    last_service: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Batch {
    pub tick: u64,
    pub request_ids: Vec<String>,
    pub tokens: u32,
}

pub struct Scheduler {
    config: Config,
    now: u64,
    active: HashMap<String, Active>,
    queued: Vec<String>,
    seen: HashSet<String>,
    latency: Vec<u64>,
    queue_delay: u64,
    queue_samples: u64,
    completed: u64,
    rejected: u64,
    cancelled: u64,
    preemptions: u64,
    generated: u64,
    batch_ticks: u64,
    batch_tokens: u64,
    max_batch: u32,
    arrived: u64,
    batches: Vec<Batch>,
    states: HashMap<String, State>,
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
            queue_samples: 0,
            completed: 0,
            rejected: 0,
            cancelled: 0,
            preemptions: 0,
            generated: 0,
            batch_ticks: 0,
            batch_tokens: 0,
            max_batch: 0,
            arrived: 0,
            batches: Vec::new(),
            states: HashMap::new(),
        }
    }
    pub fn now(&self) -> u64 {
        self.now
    }
    pub fn state(&self, id: &str) -> Option<State> {
        self.active
            .get(id)
            .map(|a| a.state)
            .or_else(|| self.states.get(id).copied())
    }
    pub fn batches(&self) -> &[Batch] {
        &self.batches
    }
    pub fn submit(&mut self, request: Request) -> bool {
        self.arrived += 1;
        let id = request.id.clone();
        let invalid = request.prompt_tokens == 0
            || request.decode_tokens == 0
            || self.config.max_batch_tokens == 0;
        if self.seen.contains(&id) || invalid || self.queued.len() >= self.config.max_queue {
            self.rejected += 1;
            if !self.seen.contains(&id) {
                self.states.insert(id.clone(), State::Rejected);
            }
            return false;
        }
        self.seen.insert(id.clone());
        self.queued.push(id.clone());
        self.active.insert(
            id.clone(),
            Active {
                remaining: request.prompt_tokens,
                arrival: request.arrival,
                request,
                state: State::Queued,
                queued_at: self.now,
                admitted_at: self.now,
                last_service: self.now,
            },
        );
        self.states.insert(id, State::Queued);
        true
    }
    pub fn cancel(&mut self, id: &str) -> bool {
        if let Some(a) = self.active.get_mut(id) {
            if matches!(a.state, State::Queued | State::Prefill | State::Decode) {
                a.state = State::Cancelled;
                self.states.insert(id.to_owned(), State::Cancelled);
                self.queued.retain(|q| q != id);
                self.cancelled += 1;
                return true;
            }
        }
        false
    }
    fn priority(&self, id: &str) -> i64 {
        let a = &self.active[id];
        let age = self.now.saturating_sub(a.queued_at) / self.config.aging_interval.max(1);
        (a.request.priority as i64).saturating_add(age.min(i64::MAX as u64) as i64)
    }
    fn admit(&mut self) {
        let mut candidates = self.queued.clone();
        if self.config.policy == Policy::AgingPriority {
            candidates.sort_by(|a, b| {
                self.priority(b)
                    .cmp(&self.priority(a))
                    .then_with(|| self.active[a].queued_at.cmp(&self.active[b].queued_at))
                    .then_with(|| a.cmp(b))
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
                self.queue_delay += self.now.saturating_sub(a.arrival);
                self.queue_samples += 1;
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
            if self.config.policy == Policy::AgingPriority {
                self.priority(b).cmp(&self.priority(a))
            } else {
                self.active[a].admitted_at.cmp(&self.active[b].admitted_at)
            }
            .then_with(|| self.active[a].admitted_at.cmp(&self.active[b].admitted_at))
            .then_with(|| a.cmp(b))
        });
        let mut budget = self.config.max_batch_tokens;
        let mut served = Vec::new();
        for id in ids {
            let Some(a) = self.active.get_mut(&id) else {
                continue;
            };
            if a.request.deadline.is_some_and(|d| d <= self.now) {
                a.state = State::Cancelled;
                self.states.insert(id.clone(), State::Cancelled);
                self.cancelled += 1;
                continue;
            }
            if budget == 0 {
                break;
            }
            let quantum = self.config.service_tokens_per_tick.max(1).min(budget);
            let amount = if a.state == State::Decode {
                1.min(budget)
            } else {
                a.remaining.min(quantum)
            };
            a.remaining -= amount;
            budget -= amount;
            a.last_service = self.now;
            served.push(id.clone());
            if a.remaining == 0 {
                if a.state == State::Prefill {
                    a.state = State::Decode;
                    a.remaining = a.request.decode_tokens;
                } else {
                    a.state = State::Completed;
                    self.completed += 1;
                    self.generated += a.request.decode_tokens as u64;
                    self.latency
                        .push(self.now.saturating_add(1).saturating_sub(a.arrival));
                    self.states.insert(id.clone(), State::Completed);
                }
            }
            self.states.insert(id.clone(), a.state);
        }
        let used = self.config.max_batch_tokens - budget;
        if used > 0 {
            self.batch_ticks += 1;
            self.batch_tokens += used as u64;
            self.max_batch = self.max_batch.max(used);
            self.batches.push(Batch {
                tick: self.now,
                request_ids: served,
                tokens: used,
            });
        }
        if let Some(age) = self.config.preempt_after {
            let mut to_preempt: Vec<String> = self
                .active
                .iter()
                .filter(|(_, a)| {
                    matches!(a.state, State::Prefill | State::Decode)
                        && self.now.saturating_sub(a.last_service) >= age.max(1)
                })
                .map(|(id, _)| id.clone())
                .collect();
            to_preempt.sort();
            for id in to_preempt {
                if let Some(a) = self.active.get_mut(&id) {
                    a.state = State::Queued;
                    a.queued_at = self.now;
                    self.states.insert(id.clone(), State::Queued);
                }
                if !self.queued.contains(&id) {
                    self.queued.push(id);
                }
                self.preemptions += 1;
            }
        }
        self.now = self.now.saturating_add(1);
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
        let percentile = |p: f64| {
            if lat.is_empty() {
                0.0
            } else {
                lat[((lat.len() - 1) as f64 * p).ceil() as usize] as f64
            }
        };
        Metrics {
            arrived: self.arrived,
            admitted: self.seen.len() as u64,
            active: self
                .active
                .values()
                .filter(|a| matches!(a.state, State::Prefill | State::Decode))
                .count() as u64,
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
            queue_delay: if self.queue_samples == 0 {
                0.0
            } else {
                self.queue_delay as f64 / self.queue_samples as f64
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
    requests.sort_by(|a, b| a.arrival.cmp(&b.arrival).then_with(|| a.id.cmp(&b.id)));
    let mut next = 0;
    while next < requests.len() || !scheduler.is_idle() {
        while next < requests.len() && requests[next].arrival <= scheduler.now() {
            scheduler.submit(requests[next].clone());
            next += 1;
        }
        scheduler.tick();
    }
    scheduler.metrics()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(id: &str, prompt: u32, decode: u32) -> Request {
        Request {
            id: id.into(),
            arrival: 0,
            prompt_tokens: prompt,
            decode_tokens: decode,
            priority: 0,
            deadline: None,
        }
    }
    #[test]
    fn token_budget_lifecycle_and_batch_observation() {
        let mut s = Scheduler::new(Config {
            max_sequences: 4,
            max_batch_tokens: 4,
            service_tokens_per_tick: 4,
            ..Config::default()
        });
        assert!(s.submit(req("a", 3, 2)));
        s.tick();
        s.tick();
        s.tick();
        assert_eq!(s.metrics().max_batch_tokens_observed, 3);
        assert_eq!(s.metrics().completed, 1);
        assert!(s.batches().iter().all(|batch| batch.tokens <= 4));
    }
    #[test]
    fn queue_is_bounded_and_cancellation_is_terminal() {
        let mut s = Scheduler::new(Config {
            max_sequences: 0,
            max_queue: 1,
            ..Config::default()
        });
        assert!(s.submit(req("a", 1, 1)));
        assert!(!s.submit(req("b", 1, 1)));
        assert!(s.cancel("a"));
        assert!(!s.cancel("a"));
        assert_eq!(s.state("a"), Some(State::Cancelled));
        assert_eq!(s.metrics().rejected, 1);
    }
}
