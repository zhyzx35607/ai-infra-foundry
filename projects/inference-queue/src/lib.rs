use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub arrival_ms: u64,
    pub prompt_tokens: u32,
    pub decode_tokens: u32,
    pub deadline_ms: u64,
    #[serde(default)]
    pub cancel_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    ShortestWork,
    DeadlineAware,
}

impl Policy {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "fifo" => Ok(Self::Fifo),
            "shortest-work" => Ok(Self::ShortestWork),
            "deadline-aware" => Ok(Self::DeadlineAware),
            _ => Err(format!("unknown policy: {value}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub max_batch: usize,
    pub prefill_ms_per_token: f64,
    pub decode_ms_per_token: f64,
    pub max_wait_ms: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_batch: 8,
            prefill_ms_per_token: 0.05,
            decode_ms_per_token: 1.0,
            max_wait_ms: 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestResult {
    pub id: u64,
    pub status: String,
    pub queue_wait_ms: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub completion_latency_ms: Option<f64>,
    pub deadline_missed: bool,
    pub starvation_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub policy: Policy,
    pub requests: usize,
    pub completed: usize,
    pub cancelled: usize,
    pub deadline_misses: usize,
    pub throughput_per_second: f64,
    pub mean_queue_wait_ms: f64,
    pub mean_ttft_ms: f64,
    pub mean_completion_latency_ms: f64,
    pub max_starvation_ms: f64,
    pub results: Vec<RequestResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Arrival,
    Complete,
    Cancel,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Event {
    time: u64,
    kind: Kind,
    id: u64,
}

#[derive(Clone)]
struct Active {
    request: Request,
    admitted: u64,
    first_token: u64,
    done: u64,
}

fn service_ms(tokens: u32, rate: f64) -> u64 {
    ((tokens as f64 * rate).ceil() as u64).max(1)
}

pub fn simulate(requests: &[Request], policy: Policy, config: &Config) -> Result<Summary, String> {
    if config.max_batch == 0
        || !config.prefill_ms_per_token.is_finite()
        || config.prefill_ms_per_token <= 0.0
        || !config.decode_ms_per_token.is_finite()
        || config.decode_ms_per_token <= 0.0
    {
        return Err("batch limit and service rates must be positive and finite".into());
    }
    let mut events = BinaryHeap::new();
    let mut seen = std::collections::HashSet::new();
    for r in requests {
        if !seen.insert(r.id) {
            return Err(format!("duplicate request id {}", r.id));
        }
        if r.prompt_tokens == 0 || r.decode_tokens == 0 || r.deadline_ms < r.arrival_ms {
            return Err(format!("invalid request {}", r.id));
        }
        events.push(Reverse(Event {
            time: r.arrival_ms,
            kind: Kind::Arrival,
            id: r.id,
        }));
        if let Some(time) = r.cancel_ms {
            if time >= r.arrival_ms {
                events.push(Reverse(Event {
                    time,
                    kind: Kind::Cancel,
                    id: r.id,
                }));
            }
        }
    }
    let by_id: HashMap<u64, Request> = requests.iter().cloned().map(|r| (r.id, r)).collect();
    let mut pending: Vec<Request> = Vec::new();
    let mut active: Vec<Active> = Vec::new();
    let mut output: HashMap<u64, RequestResult> = HashMap::new();
    let mut now = 0;
    while let Some(Reverse(event)) = events.pop() {
        now = event.time;
        match event.kind {
            Kind::Complete => {
                if let Some(pos) = active
                    .iter()
                    .position(|a| a.request.id == event.id && a.done == now)
                {
                    let a = active.remove(pos);
                    output.insert(
                        a.request.id,
                        RequestResult {
                            id: a.request.id,
                            status: "completed".into(),
                            queue_wait_ms: Some((a.admitted - a.request.arrival_ms) as f64),
                            ttft_ms: Some((a.first_token - a.request.arrival_ms) as f64),
                            completion_latency_ms: Some((a.done - a.request.arrival_ms) as f64),
                            deadline_missed: a.done > a.request.deadline_ms,
                            starvation_ms: Some((a.admitted - a.request.arrival_ms) as f64),
                        },
                    );
                }
            }
            Kind::Cancel => {
                if let Some(pos) = pending.iter().position(|r| r.id == event.id) {
                    let r = pending.remove(pos);
                    output.insert(r.id, cancelled(r.id));
                } else if let Some(pos) = active
                    .iter()
                    .position(|a| a.request.id == event.id && a.done > now)
                {
                    let a = active.remove(pos);
                    output.insert(a.request.id, cancelled(a.request.id));
                }
            }
            Kind::Arrival => pending.push(by_id[&event.id].clone()),
        }
        let slots = config.max_batch.saturating_sub(active.len());
        if pending.is_empty() || slots == 0 {
            continue;
        }
        if let Some(Reverse(next)) = events.peek() {
            if next.time > now && next.kind == Kind::Arrival && next.time - now < config.max_wait_ms
            {
                continue;
            }
        }
        pending.sort_by_key(|r| match policy {
            Policy::Fifo => (r.arrival_ms, r.id),
            Policy::ShortestWork => (
                (u64::from(r.prompt_tokens) + u64::from(r.decode_tokens)),
                r.arrival_ms,
            ),
            Policy::DeadlineAware => (r.deadline_ms, r.arrival_ms),
        });
        let n = pending.len().min(slots);
        let batch: Vec<_> = pending.drain(..n).collect();
        let prefill = batch.iter().map(|r| r.prompt_tokens).max().unwrap_or(1);
        let prompt = service_ms(prefill, config.prefill_ms_per_token);
        let first = now.saturating_add(prompt);
        for r in batch {
            let done =
                first.saturating_add(service_ms(r.decode_tokens, config.decode_ms_per_token));
            active.push(Active {
                request: r.clone(),
                admitted: now,
                first_token: first,
                done,
            });
            events.push(Reverse(Event {
                time: done,
                kind: Kind::Complete,
                id: r.id,
            }));
            if let Some(c) = r.cancel_ms {
                if c > now && c < done {
                    events.push(Reverse(Event {
                        time: c,
                        kind: Kind::Cancel,
                        id: r.id,
                    }));
                }
            }
        }
    }
    for r in pending {
        output.insert(r.id, cancelled(r.id));
    }
    for a in active {
        output.entry(a.request.id).or_insert_with(|| RequestResult {
            id: a.request.id,
            status: "completed".into(),
            queue_wait_ms: Some((a.admitted - a.request.arrival_ms) as f64),
            ttft_ms: Some((a.first_token - a.request.arrival_ms) as f64),
            completion_latency_ms: Some((a.done - a.request.arrival_ms) as f64),
            deadline_missed: a.done > a.request.deadline_ms,
            starvation_ms: Some((a.admitted - a.request.arrival_ms) as f64),
        });
    }
    let mut results: Vec<_> = requests
        .iter()
        .map(|r| output.remove(&r.id).unwrap_or_else(|| cancelled(r.id)))
        .collect();
    results.sort_by_key(|r| r.id);
    let completed = results.iter().filter(|r| r.status == "completed").count();
    let cancelled_count = results.iter().filter(|r| r.status == "cancelled").count();
    let misses = results
        .iter()
        .filter(|r| r.status == "completed" && r.deadline_missed)
        .count();
    let avg = |f: fn(&RequestResult) -> Option<f64>| {
        let xs: Vec<_> = results.iter().filter_map(f).collect();
        if xs.is_empty() {
            0.0
        } else {
            xs.iter().sum::<f64>() / xs.len() as f64
        }
    };
    let span = requests
        .iter()
        .map(|r| r.arrival_ms)
        .max()
        .unwrap_or(0)
        .max(now)
        .max(1);
    let max_starvation_ms = results
        .iter()
        .filter_map(|r| r.starvation_ms)
        .fold(0.0, f64::max);
    Ok(Summary {
        policy,
        requests: requests.len(),
        completed,
        cancelled: cancelled_count,
        deadline_misses: misses,
        throughput_per_second: completed as f64 * 1000.0 / span as f64,
        mean_queue_wait_ms: avg(|r| r.queue_wait_ms),
        mean_ttft_ms: avg(|r| r.ttft_ms),
        mean_completion_latency_ms: avg(|r| r.completion_latency_ms),
        max_starvation_ms,
        results,
    })
}
fn cancelled(id: u64) -> RequestResult {
    RequestResult {
        id,
        status: "cancelled".into(),
        queue_wait_ms: None,
        ttft_ms: None,
        completion_latency_ms: None,
        deadline_missed: false,
        starvation_ms: None,
    }
}

/// Small stable xorshift generator; output is reproducible across platforms.
pub fn generate(seed: u64, count: usize, arrival_gap_ms: u64) -> Vec<Request> {
    let mut state = seed.max(1);
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    (0..count)
        .map(|i| {
            let arrival = (i as u64).saturating_mul(arrival_gap_ms);
            let prompt = 1 + (next() % 512) as u32;
            let decode = 1 + (next() % 256) as u32;
            let slack = 30 + next() % 300;
            let cancel = if next() % 19 == 0 {
                Some(arrival + 10 + next() % 200)
            } else {
                None
            };
            Request {
                id: i as u64,
                arrival_ms: arrival,
                prompt_tokens: prompt,
                decode_tokens: decode,
                deadline_ms: arrival + slack,
                cancel_ms: cancel,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policies_are_deterministic_and_account_for_all_requests() {
        let rs = generate(42, 80, 1);
        let cfg = Config::default();
        for p in [Policy::Fifo, Policy::ShortestWork, Policy::DeadlineAware] {
            let a = simulate(&rs, p, &cfg).unwrap();
            let b = simulate(&rs, p, &cfg).unwrap();
            assert_eq!(
                serde_json::to_string(&a).unwrap(),
                serde_json::to_string(&b).unwrap()
            );
            assert_eq!(a.requests, a.completed + a.cancelled);
            assert_eq!(
                a.deadline_misses,
                a.results
                    .iter()
                    .filter(|r| r.status == "completed" && r.deadline_missed)
                    .count()
            );
        }
    }
    #[test]
    fn rejects_invalid_batch_and_duplicate_ids() {
        assert!(simulate(
            &[],
            Policy::Fifo,
            &Config {
                max_batch: 0,
                ..Config::default()
            }
        )
        .is_err());
        let r = Request {
            id: 1,
            arrival_ms: 0,
            prompt_tokens: 1,
            decode_tokens: 1,
            deadline_ms: 3,
            cancel_ms: None,
        };
        assert!(simulate(&[r.clone(), r], Policy::Fifo, &Config::default()).is_err());
    }
}
