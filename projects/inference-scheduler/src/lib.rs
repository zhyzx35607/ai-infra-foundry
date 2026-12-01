use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub prompt_tokens: u32,
    pub max_new_tokens: u32,
    pub priority: i32,
    pub deadline: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Input {
    Submit { request: Request },
    Cancel { id: String },
    Tick,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    DuplicateId,
    InvalidLength,
    Capacity,
    QueueFull,
    DeadlineTooShort,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Decision {
    Admitted {
        id: String,
        reserved_kv_tokens: u32,
    },
    Rejected {
        id: String,
        reason: RejectReason,
    },
    Cancelled {
        id: String,
        found: bool,
    },
    Batch {
        tick: u64,
        prefill: Vec<String>,
        decode: Vec<String>,
        expired: Vec<String>,
    },
    Summary {
        counters: Counters,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Counters {
    pub admitted: u64,
    pub rejected: u64,
    pub completed: u64,
    pub cancelled: u64,
    pub deadline_misses: u64,
    pub generated_tokens: u64,
    pub peak_reserved_kv_tokens: u64,
    pub queue_delay_ticks: u64,
    pub queue_delay_samples: u64,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub kv_capacity: u32,
    pub queue_capacity: usize,
    pub prefill_token_budget: u32,
    pub decode_token_budget: u32,
    pub max_batch_size: usize,
    pub priority_aging_ticks: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            kv_capacity: 8192,
            queue_capacity: 256,
            prefill_token_budget: 2048,
            decode_token_budget: 64,
            max_batch_size: 32,
            priority_aging_ticks: 8,
        }
    }
}

#[derive(Clone)]
struct Active {
    req: Request,
    remaining_prompt: u32,
    generated: u32,
    admitted_at: u64,
    prefilling: bool,
    last_scheduled: u64,
}

pub struct Scheduler {
    config: Config,
    now: u64,
    reserved: u32,
    active: HashMap<String, Active>,
    order: VecDeque<String>,
    seen_ids: std::collections::HashSet<String>,
    counters: Counters,
}

impl Scheduler {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            now: 0,
            reserved: 0,
            active: HashMap::new(),
            order: VecDeque::new(),
            seen_ids: std::collections::HashSet::new(),
            counters: Counters::default(),
        }
    }
    pub fn now(&self) -> u64 {
        self.now
    }
    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    pub fn submit(&mut self, req: Request) -> Decision {
        let id = req.id.clone();
        let queue_size = self.active.len();
        let reason = if self.seen_ids.contains(&id) {
            Some(RejectReason::DuplicateId)
        } else if req.prompt_tokens == 0 || req.max_new_tokens == 0 {
            Some(RejectReason::InvalidLength)
        } else if req.prompt_tokens.checked_add(req.max_new_tokens).is_none_or(|n| {
            n > self.config.kv_capacity || self.reserved.saturating_add(n) > self.config.kv_capacity
        })
        {
            Some(RejectReason::Capacity)
        } else if req.deadline <= self.now {
            Some(RejectReason::DeadlineTooShort)
        } else if queue_size >= self.config.queue_capacity {
            Some(RejectReason::QueueFull)
        } else {
            None
        };
        if let Some(reason) = reason {
            self.counters.rejected += 1;
            return Decision::Rejected { id, reason };
        }
        let reserve = req.prompt_tokens + req.max_new_tokens;
        self.reserved += reserve;
        self.counters.peak_reserved_kv_tokens = self
            .counters
            .peak_reserved_kv_tokens
            .max(self.reserved as u64);
        self.active.insert(
            id.clone(),
            Active {
                remaining_prompt: req.prompt_tokens,
                generated: 0,
                admitted_at: self.now,
                prefilling: true,
                last_scheduled: self.now,
                req,
            },
        );
        self.seen_ids.insert(id.clone());
        self.order.push_back(id.clone());
        self.counters.admitted += 1;
        Decision::Admitted {
            id,
            reserved_kv_tokens: reserve,
        }
    }

    pub fn cancel(&mut self, id: &str) -> Decision {
        let found = if let Some(a) = self.active.remove(id) {
            self.reserved -= a.req.prompt_tokens + a.req.max_new_tokens;
            self.order.retain(|x| x != id);
            self.counters.cancelled += 1;
            true
        } else {
            false
        };
        Decision::Cancelled {
            id: id.to_owned(),
            found,
        }
    }

    pub fn tick(&mut self) -> Decision {
        self.now += 1;
        let mut expired = Vec::new();
        let expired_ids: Vec<_> = self
            .active
            .iter()
            .filter(|(_, a)| a.req.deadline <= self.now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired_ids {
            if let Some(a) = self.active.remove(&id) {
                self.reserved -= a.req.prompt_tokens + a.req.max_new_tokens;
                self.counters.deadline_misses += 1;
                expired.push(id.clone());
                self.order.retain(|x| x != &id);
            }
        }
        let mut prefill = Vec::new();
        let mut decode = Vec::new();
        let mut budget = self.config.prefill_token_budget;
        let mut candidates: Vec<_> = self
            .order
            .iter()
            .filter_map(|id| {
                self.active.get(id).map(|a| {
                    (
                        id.clone(),
                        i64::from(a.req.priority)
                            + ((self.now - a.admitted_at) / self.config.priority_aging_ticks.max(1))
                                as i64,
                        a.prefilling,
                        a.remaining_prompt,
                    )
                })
            })
            .collect();
        candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (id, _, is_prefill, tokens) in candidates {
            if !is_prefill || prefill.len() >= self.config.max_batch_size || tokens > budget {
                continue;
            }
            budget -= tokens;
            if let Some(active) = self.active.get_mut(&id) {
                active.remaining_prompt = 0;
                active.prefilling = false;
                active.last_scheduled = self.now;
            }
            prefill.push(id);
        }
        let mut decodes: Vec<_> = self
            .active
            .iter()
            .filter(|(_, a)| !a.prefilling && a.generated < a.req.max_new_tokens)
            .map(|(id, a)| {
                (
                    id.clone(),
                    i64::from(a.req.priority)
                        + ((self.now - a.admitted_at) / self.config.priority_aging_ticks.max(1))
                            as i64,
                    a.last_scheduled,
                )
            })
            .collect();
        decodes.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        let mut decode_budget = self.config.decode_token_budget;
        let mut complete = Vec::new();
        for (id, _, _) in decodes.into_iter().take(self.config.max_batch_size) {
            if decode_budget == 0 {
                break;
            }
            decode_budget -= 1;
            if let Some(a) = self.active.get_mut(&id) {
                a.generated += 1;
                a.last_scheduled = self.now;
                self.counters.generated_tokens += 1;
                if a.generated == 1 {
                    self.counters.queue_delay_ticks += self.now.saturating_sub(a.admitted_at);
                    self.counters.queue_delay_samples += 1;
                }
                decode.push(id.clone());
                if a.generated >= a.req.max_new_tokens {
                    complete.push(id);
                }
            }
        }
        for id in complete {
            if let Some(a) = self.active.remove(&id) {
                self.reserved -= a.req.prompt_tokens + a.req.max_new_tokens;
                self.counters.completed += 1;
                self.order.retain(|x| x != &id);
            }
        }
        Decision::Batch {
            tick: self.now,
            prefill,
            decode,
            expired,
        }
    }

    pub fn summary(&self) -> Decision {
        Decision::Summary {
            counters: self.counters.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Benchmark {
    pub requests: usize,
    pub elapsed_ticks: u64,
    pub throughput_tokens_per_tick: f64,
    pub mean_queue_delay_ticks: f64,
    pub deadline_misses: u64,
    pub peak_reserved_kv_tokens: u64,
}

pub fn benchmark(counters: &Counters, requests: usize, elapsed_ticks: u64) -> Benchmark {
    Benchmark {
        requests,
        elapsed_ticks,
        throughput_tokens_per_tick: if elapsed_ticks == 0 {
            0.0
        } else {
            counters.generated_tokens as f64 / elapsed_ticks as f64
        },
        mean_queue_delay_ticks: if counters.queue_delay_samples == 0 {
            0.0
        } else {
            counters.queue_delay_ticks as f64 / counters.queue_delay_samples as f64
        },
        deadline_misses: counters.deadline_misses,
        peak_reserved_kv_tokens: counters.peak_reserved_kv_tokens,
    }
}

pub fn synthetic_workload(count: usize) -> Vec<Input> {
    let mut lines = Vec::new();
    for n in 0..count {
        lines.push(Input::Submit {
            request: Request {
                id: format!("req-{n:03}"),
                prompt_tokens: 4 + (n % 5) as u32,
                max_new_tokens: 2 + (n % 4) as u32,
                priority: (n % 3) as i32,
                deadline: 40 + (n % 7) as u64,
            },
        });
    }
    for _ in 0..64 {
        lines.push(Input::Tick);
    }
    lines
}

pub fn run(inputs: impl IntoIterator<Item = Input>, config: Config) -> (Vec<Decision>, Benchmark) {
    let mut scheduler = Scheduler::new(config);
    let mut decisions = Vec::new();
    let mut requests = 0;
    for input in inputs {
        match input {
            Input::Submit { request } => {
                requests += 1;
                decisions.push(scheduler.submit(request));
            }
            Input::Cancel { id } => decisions.push(scheduler.cancel(&id)),
            Input::Tick => decisions.push(scheduler.tick()),
        }
    }
    let elapsed = scheduler.now();
    decisions.push(scheduler.summary());
    (
        decisions,
        benchmark(scheduler.counters(), requests, elapsed),
    )
}

pub fn parse_jsonl(input: &str) -> anyhow::Result<Vec<Input>> {
    input
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(id: &str, prompt_tokens: u32, max_new_tokens: u32) -> Request {
        Request {
            id: id.into(),
            prompt_tokens,
            max_new_tokens,
            priority: 0,
            deadline: 20,
        }
    }
    #[test]
    fn capacity_completion_and_cancellation_release_reservations() {
        let mut s = Scheduler::new(Config {
            kv_capacity: 10,
            prefill_token_budget: 10,
            ..Config::default()
        });
        assert!(matches!(
            s.submit(request("a", 4, 4)),
            Decision::Admitted { .. }
        ));
        assert!(matches!(
            s.submit(request("b", 2, 2)),
            Decision::Rejected {
                reason: RejectReason::Capacity,
                ..
            }
        ));
        s.cancel("a");
        assert!(matches!(
            s.submit(request("b", 2, 2)),
            Decision::Admitted { .. }
        ));
        s.tick();
        s.tick();
        s.tick();
        assert_eq!(s.reserved, 0);
    }
    #[test]
    fn deadline_and_duplicate_are_explicit() {
        let mut s = Scheduler::new(Config::default());
        let r = request("x", 2, 2);
        assert!(matches!(s.submit(r.clone()), Decision::Admitted { .. }));
        assert!(matches!(
            s.submit(r.clone()),
            Decision::Rejected {
                reason: RejectReason::DuplicateId,
                ..
            }
        ));
        let mut expiring = request("y", 2, 2);
        expiring.deadline = 1;
        assert!(matches!(s.submit(expiring), Decision::Admitted { .. }));
        assert!(matches!(s.tick(), Decision::Batch { expired, .. } if expired == vec!["y"]));
        assert_eq!(s.counters().deadline_misses, 1);
    }
}
