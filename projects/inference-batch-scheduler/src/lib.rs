pub mod batching;

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub id: String,
    pub arrival_us: u64,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub deadline_us: u64,
    #[serde(default)]
    pub cancel_us: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device {
    pub max_batch_size: usize,
    pub max_total_tokens: u64,
    pub memory_bytes: u64,
    pub bytes_per_token: u64,
    pub queue_depth: usize,
    pub prefill_us_per_token: u64,
    pub decode_us_per_token: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    ShortestWork,
    DeadlineAware,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Workload {
    pub seed: u64,
    pub device: Device,
    pub requests: Vec<Request>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub policy: Policy,
    pub seed: u64,
    pub requests: usize,
    pub queued: usize,
    pub dispatched: usize,
    pub completed: usize,
    pub running_at_end: usize,
    pub expired_running: usize,
    pub cancelled: usize,
    pub expired: usize,
    pub deadline_misses: usize,
    pub completed_after_deadline: usize,
    pub useful_output_tokens: u64,
    pub elapsed_us: u64,
    pub throughput_tokens_per_second: f64,
    pub p50_latency_us: u64,
    pub p95_latency_us: u64,
    pub padded_token_overhead: u64,
}

impl Device {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_batch_size == 0 || self.queue_depth == 0 {
            return Err("batch size and queue depth must be positive".into());
        }
        if self.max_total_tokens == 0 || self.memory_bytes == 0 || self.bytes_per_token == 0 {
            return Err("token and memory capacities must be positive".into());
        }
        if self.prefill_us_per_token == 0 || self.decode_us_per_token == 0 {
            return Err("service rates must be positive".into());
        }
        if self.max_total_tokens > self.memory_bytes / self.bytes_per_token {
            return Err("token capacity exceeds memory capacity".into());
        }
        Ok(())
    }
}

impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        self.device.validate()?;
        let mut ids = std::collections::HashSet::new();
        for r in &self.requests {
            if r.id.is_empty() || !ids.insert(&r.id) {
                return Err("request IDs must be non-empty and unique".into());
            }
            if r.input_tokens == 0 || r.output_tokens == 0 {
                return Err(format!("request {} has a zero token count", r.id));
            }
            if r.deadline_us < r.arrival_us {
                return Err(format!("request {} deadline precedes arrival", r.id));
            }
            if r.cancel_us.is_some_and(|t| t < r.arrival_us) {
                return Err(format!("request {} cancellation precedes arrival", r.id));
            }
            if u64::from(r.input_tokens) + u64::from(r.output_tokens) > self.device.max_total_tokens
                || u64::from(r.input_tokens.max(r.output_tokens)) * self.device.bytes_per_token
                    > self.device.memory_bytes
            {
                return Err(format!("request {} exceeds device capacity", r.id));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Queued,
    Running,
    Completed,
    Cancelled,
    Expired,
}

pub fn simulate(workload: &Workload, policy: Policy) -> Result<Summary, String> {
    workload.validate()?;
    let d = &workload.device;
    let mut requests = workload.requests.clone();
    requests.sort_by_key(|r| (r.arrival_us, r.id.clone()));
    let mut states: HashMap<String, State> = requests
        .iter()
        .map(|r| (r.id.clone(), State::Queued))
        .collect();
    let mut queue: Vec<usize> = Vec::new();
    let mut arrivals = 0;
    let mut now = 0_u64;
    let mut running: BinaryHeap<Reverse<(u64, usize, u64)>> = BinaryHeap::new();
    let mut serial = 0_u64;
    let mut latencies = Vec::new();
    let (mut dispatched, mut completed, mut cancelled, mut expired) = (0, 0, 0, 0);
    let (mut useful, mut padded, mut last_completion) = (0_u64, 0_u64, 0_u64);
    let mut completed_after_deadline = 0;
    let mut expired_running = 0;

    while arrivals < requests.len() || !queue.is_empty() || !running.is_empty() {
        let mut arrived_now = false;
        while arrivals < requests.len() && requests[arrivals].arrival_us <= now {
            queue.push(arrivals);
            arrivals += 1;
            arrived_now = true;
        }
        while let Some(Reverse((finish, idx, _))) = running.peek().copied() {
            if finish > now {
                break;
            }
            running.pop();
            let r = &requests[idx];
            if states[&r.id] == State::Running {
                states.insert(r.id.clone(), State::Completed);
                completed += 1;
                if now > r.deadline_us {
                    completed_after_deadline += 1;
                }
                useful += u64::from(r.output_tokens);
                latencies.push(now.saturating_sub(r.arrival_us));
                last_completion = now;
            }
        }
        let mut retained = Vec::new();
        for idx in queue.drain(..) {
            let r = &requests[idx];
            if r.cancel_us.is_some_and(|t| t <= now) {
                states.insert(r.id.clone(), State::Cancelled);
                cancelled += 1;
            } else if r.deadline_us <= now {
                states.insert(r.id.clone(), State::Expired);
                expired += 1;
                expired_running += 1;
            } else {
                retained.push(idx);
            }
        }
        queue = retained;
        let cancelled_running: Vec<usize> = running
            .iter()
            .filter_map(|Reverse((_, idx, _))| {
                requests[*idx]
                    .cancel_us
                    .is_some_and(|cancel_at| cancel_at <= now)
                    .then_some(*idx)
            })
            .collect();
        for idx in cancelled_running {
            let r = &requests[idx];
            if states[&r.id] == State::Running {
                states.insert(r.id.clone(), State::Cancelled);
                cancelled += 1;
            }
        }
        let expired_running_now: Vec<usize> = running
            .iter()
            .filter_map(|Reverse((_, idx, _))| (requests[*idx].deadline_us <= now).then_some(*idx))
            .collect();
        for idx in expired_running_now {
            let r = &requests[idx];
            if states[&r.id] == State::Running {
                states.insert(r.id.clone(), State::Expired);
                expired += 1;
            }
        }
        if !queue.is_empty() && (arrived_now || running.is_empty()) {
            let headroom = d.queue_depth.saturating_sub(running.len());
            if headroom > 0 {
                queue.sort_by(|a, b| match policy {
                    Policy::Fifo => requests[*a]
                        .arrival_us
                        .cmp(&requests[*b].arrival_us)
                        .then(requests[*a].id.cmp(&requests[*b].id)),
                    Policy::ShortestWork => work(&requests[*a], d)
                        .cmp(&work(&requests[*b], d))
                        .then(requests[*a].arrival_us.cmp(&requests[*b].arrival_us))
                        .then(requests[*a].id.cmp(&requests[*b].id)),
                    Policy::DeadlineAware => requests[*a]
                        .deadline_us
                        .cmp(&requests[*b].deadline_us)
                        .then(work(&requests[*a], d).cmp(&work(&requests[*b], d)))
                        .then(requests[*a].id.cmp(&requests[*b].id)),
                });
                let mut batch = Vec::new();
                let mut tokens = 0_u64;
                for &idx in &queue {
                    if batch.len() == d.max_batch_size || batch.len() == headroom {
                        break;
                    }
                    let r = &requests[idx];
                    let t = u64::from(r.input_tokens) + u64::from(r.output_tokens);
                    if tokens + t <= d.max_total_tokens {
                        batch.push(idx);
                        tokens += t;
                    }
                }
                if !batch.is_empty() {
                    let max_len = batch
                        .iter()
                        .map(|i| requests[*i].input_tokens.max(requests[*i].output_tokens))
                        .max()
                        .unwrap_or(0);
                    let total_len: u64 = batch
                        .iter()
                        .map(|i| {
                            u64::from(requests[*i].input_tokens.max(requests[*i].output_tokens))
                        })
                        .sum();
                    padded += u64::from(max_len) * batch.len() as u64 - total_len;
                    let service = batch
                        .iter()
                        .map(|i| work(&requests[*i], d))
                        .max()
                        .unwrap_or(1)
                        .max(1);
                    for idx in &batch {
                        let r = &requests[*idx];
                        states.insert(r.id.clone(), State::Running);
                        serial += 1;
                        running.push(Reverse((now.saturating_add(service), *idx, serial)));
                        dispatched += 1;
                    }
                    queue.retain(|idx| !batch.contains(idx));
                }
            }
        }
        let next_arrival = requests.get(arrivals).map(|r| r.arrival_us);
        let next_finish = running.peek().map(|entry| entry.0 .0);
        let next_queue_event = queue
            .iter()
            .flat_map(|idx| {
                let r = &requests[*idx];
                [r.cancel_us, Some(r.deadline_us)].into_iter().flatten()
            })
            .filter(|time| *time > now)
            .min();
        let next_running_cancel = running
            .iter()
            .filter_map(|Reverse((_, idx, _))| requests[*idx].cancel_us)
            .filter(|time| *time > now)
            .min();
        let next_running_deadline = running
            .iter()
            .map(|Reverse((_, idx, _))| requests[*idx].deadline_us)
            .filter(|time| *time > now)
            .min();
        let next = [
            next_arrival,
            next_finish,
            next_queue_event,
            next_running_cancel,
            next_running_deadline,
        ]
        .into_iter()
        .flatten()
        .filter(|time| *time > now)
        .min();
        if let Some(next_time) = next {
            now = next_time;
        } else if !queue.is_empty() && running.is_empty() {
            return Err("queued requests cannot be scheduled under device limits".into());
        }
    }
    latencies.sort_unstable();
    let percentile = |p: usize| -> u64 {
        if latencies.is_empty() {
            0
        } else {
            latencies[((latencies.len() - 1) * p).div_ceil(100)]
        }
    };
    let elapsed = last_completion;
    let queued = states.values().filter(|s| **s == State::Queued).count();
    let running_at_end = states.values().filter(|s| **s == State::Running).count();
    Ok(Summary {
        policy,
        seed: workload.seed,
        requests: requests.len(),
        queued,
        dispatched,
        completed,
        running_at_end,
        expired_running,
        cancelled,
        expired,
        deadline_misses: expired + completed_after_deadline,
        completed_after_deadline,
        useful_output_tokens: useful,
        elapsed_us: elapsed,
        throughput_tokens_per_second: if elapsed == 0 {
            0.0
        } else {
            useful as f64 * 1_000_000.0 / elapsed as f64
        },
        p50_latency_us: percentile(50),
        p95_latency_us: percentile(95),
        padded_token_overhead: padded,
    })
}

fn work(r: &Request, d: &Device) -> u64 {
    u64::from(r.input_tokens) * d.prefill_us_per_token
        + u64::from(r.output_tokens) * d.decode_us_per_token
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Workload {
        Workload {
            seed: 7,
            device: Device {
                max_batch_size: 2,
                max_total_tokens: 64,
                memory_bytes: 4096,
                bytes_per_token: 64,
                queue_depth: 4,
                prefill_us_per_token: 2,
                decode_us_per_token: 3,
            },
            requests: vec![
                Request {
                    id: "a".into(),
                    arrival_us: 0,
                    input_tokens: 8,
                    output_tokens: 4,
                    deadline_us: 1000,
                    cancel_us: None,
                },
                Request {
                    id: "b".into(),
                    arrival_us: 0,
                    input_tokens: 4,
                    output_tokens: 4,
                    deadline_us: 1000,
                    cancel_us: None,
                },
                Request {
                    id: "c".into(),
                    arrival_us: 100,
                    input_tokens: 4,
                    output_tokens: 4,
                    deadline_us: 100,
                    cancel_us: None,
                },
            ],
        }
    }
    #[test]
    fn capacity_and_reconciliation() {
        let s = simulate(&fixture(), Policy::DeadlineAware).unwrap();
        assert_eq!(s.requests, s.completed + s.cancelled + s.expired + s.queued);
        assert_eq!(s.dispatched, s.completed);
        assert_eq!(s.expired, 1);
    }
    #[test]
    fn policies_are_replayable_and_distinct() {
        let w = fixture();
        let a = simulate(&w, Policy::Fifo).unwrap();
        let b = simulate(&w, Policy::Fifo).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        assert!(simulate(&w, Policy::ShortestWork).is_ok());
        assert!(simulate(&w, Policy::DeadlineAware).is_ok());
    }

    #[test]
    fn cancellation_and_deadline_events_reconcile_dispatched_work() {
        let mut w = fixture();
        w.requests[0].cancel_us = Some(1);
        w.requests[1].deadline_us = 1;
        let s = simulate(&w, Policy::Fifo).unwrap();
        assert_eq!(s.cancelled, 1);
        assert_eq!(s.expired, 2);
        assert_eq!(
            s.requests,
            s.completed + s.cancelled + s.expired + s.queued + s.running_at_end
        );
        assert_eq!(
            s.dispatched,
            s.completed + s.cancelled + s.expired_running + s.running_at_end
        );
    }
}
