use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::error::Error;
use std::fmt::{Display, Formatter};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub id: String,
    pub arrival: u64,
    pub sequence_length: u32,
    pub deadline: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Policy {
    Fifo,
    LengthBucketed,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub max_tokens: u64,
    pub max_items: usize,
    pub max_wait: u64,
    pub service_tokens_per_tick: u64,
    pub policy: Policy,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_tokens: 4096,
            max_items: 16,
            max_wait: 5,
            service_tokens_per_tick: 512,
            policy: Policy::Fifo,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Batch {
    pub started_at: u64,
    pub completed_at: u64,
    pub request_ids: Vec<String>,
    pub token_work: u64,
    pub padding_tokens: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub requests: usize,
    pub completed: usize,
    pub deadline_misses: usize,
    pub throughput_per_tick: f64,
    pub latency_p50: f64,
    pub latency_p95: f64,
    pub latency_p99: f64,
    pub mean_queue_latency: f64,
    pub mean_batch_occupancy: f64,
    pub padding_waste_ratio: f64,
    pub batches: Vec<Batch>,
}

#[derive(Debug)]
pub struct TraceError(pub String);
impl Display for TraceError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl Error for TraceError {}

pub fn validate_trace(mut requests: Vec<Request>) -> Result<Vec<Request>, TraceError> {
    if requests.is_empty() {
        return Err(TraceError("trace must contain at least one request".into()));
    }
    requests.sort_by_key(|r| (r.arrival, r.id.clone()));
    let mut ids = std::collections::HashSet::new();
    for request in &requests {
        if request.id.is_empty() || !ids.insert(request.id.clone()) {
            return Err(TraceError(
                "request ids must be non-empty and unique".into(),
            ));
        }
        if request.sequence_length == 0 {
            return Err(TraceError(format!(
                "request {} has zero sequence_length",
                request.id
            )));
        }
        if request.deadline < request.arrival {
            return Err(TraceError(format!(
                "request {} deadline precedes arrival",
                request.id
            )));
        }
    }
    Ok(requests)
}

#[derive(Eq)]
struct Ready {
    index: usize,
    arrival: u64,
    length: u32,
    id: String,
    policy: Policy,
}
impl PartialEq for Ready {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index
    }
}
impl Ord for Ready {
    fn cmp(&self, other: &Self) -> Ordering {
        let left = if self.policy == Policy::Fifo {
            (0, self.arrival, 0, self.index)
        } else {
            (1, self.arrival, self.length as u64, self.index)
        };
        let right = if other.policy == Policy::Fifo {
            (0, other.arrival, 0, other.index)
        } else {
            (1, other.arrival, other.length as u64, other.index)
        };
        right.cmp(&left)
    }
}
impl PartialOrd for Ready {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn simulate(requests: &[Request], config: &Config) -> Result<Report, TraceError> {
    if config.max_tokens == 0 || config.max_items == 0 || config.service_tokens_per_tick == 0 {
        return Err(TraceError(
            "capacity and service rate must be positive".into(),
        ));
    }
    let requests = validate_trace(requests.to_vec())?;
    let mut pending: Vec<usize> = (0..requests.len()).collect();
    pending.sort_by_key(|i| (requests[*i].arrival, *i));
    let (mut next, mut now) = (0usize, requests[0].arrival);
    let mut ready = BinaryHeap::new();
    let mut latency = vec![0u64; requests.len()];
    let mut queue_latency = vec![0u64; requests.len()];
    let mut batches = Vec::new();
    let mut misses = 0;
    while next < pending.len() || !ready.is_empty() {
        while next < pending.len() && requests[pending[next]].arrival <= now {
            let i = pending[next];
            ready.push(Ready {
                index: i,
                arrival: requests[i].arrival,
                length: requests[i].sequence_length,
                id: requests[i].id.clone(),
                policy: config.policy,
            });
            next += 1;
        }
        if ready.is_empty() {
            now = requests[pending[next]].arrival;
            continue;
        }
        let first = ready.peek().expect("ready").index;
        let wait_until = requests[first].arrival.saturating_add(config.max_wait);
        if next < pending.len() && now < wait_until && ready.len() < config.max_items {
            let earliest = requests[pending[next]].arrival;
            if earliest <= wait_until {
                now = earliest;
                continue;
            }
            now = wait_until;
        }
        let started = now;
        let mut chosen = Vec::new();
        let mut sum = 0u64;
        let mut largest = 0u64;
        while chosen.len() < config.max_items {
            let Some(candidate) = ready.pop() else { break };
            let len = candidate.length as u64;
            if len > config.max_tokens {
                return Err(TraceError(format!(
                    "request {} exceeds max_tokens",
                    candidate.id
                )));
            }
            if sum.saturating_add(len) > config.max_tokens {
                ready.push(candidate);
                break;
            }
            sum += len;
            largest = largest.max(len);
            chosen.push(candidate.index);
        }
        if chosen.is_empty() {
            return Err(TraceError("scheduler made no progress".into()));
        }
        let service = sum.div_ceil(config.service_tokens_per_tick).max(1);
        let done = now.saturating_add(service);
        let padding = largest
            .saturating_mul(chosen.len() as u64)
            .saturating_sub(sum);
        for &i in &chosen {
            latency[i] = done.saturating_sub(requests[i].arrival);
            queue_latency[i] = started.saturating_sub(requests[i].arrival);
            if done > requests[i].deadline {
                misses += 1;
            }
        }
        batches.push(Batch {
            started_at: started,
            completed_at: done,
            request_ids: chosen.iter().map(|i| requests[*i].id.clone()).collect(),
            token_work: sum,
            padding_tokens: padding,
        });
        now = done;
    }
    let mut sorted = latency.clone();
    sorted.sort_unstable();
    let percentile = |p: usize| -> f64 { sorted[((sorted.len() - 1) * p).div_ceil(100)] as f64 };
    let elapsed = now.saturating_sub(requests[0].arrival).max(1);
    let padding: u64 = batches.iter().map(|b| b.padding_tokens).sum();
    let slots: u64 = batches
        .iter()
        .map(|b| {
            b.request_ids.len() as u64
                * requests
                    .iter()
                    .filter(|r| b.request_ids.contains(&r.id))
                    .map(|r| r.sequence_length as u64)
                    .max()
                    .unwrap_or(0)
        })
        .sum();
    Ok(Report {
        requests: requests.len(),
        completed: requests.len(),
        deadline_misses: misses,
        throughput_per_tick: requests.len() as f64 / elapsed as f64,
        latency_p50: percentile(50),
        latency_p95: percentile(95),
        latency_p99: percentile(99),
        mean_queue_latency: queue_latency.iter().sum::<u64>() as f64 / requests.len() as f64,
        mean_batch_occupancy: batches.iter().map(|b| b.request_ids.len()).sum::<usize>() as f64
            / batches.len() as f64,
        padding_waste_ratio: if slots == 0 {
            0.0
        } else {
            padding as f64 / slots as f64
        },
        batches,
    })
}

pub fn seeded_trace(seed: u64, count: usize) -> Vec<Request> {
    let mut state = seed;
    let mut requests = Vec::with_capacity(count);
    for i in 0..count {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let arrival = (i as u64 * 3) + (state >> 61);
        let length = 32 + ((state >> 32) % 480) as u32;
        requests.push(Request {
            id: format!("r{i:04}"),
            arrival,
            sequence_length: length,
            deadline: arrival + 20 + (state % 40),
        });
    }
    requests
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constrained_capacity_causes_expected_deadline_misses_deterministically() {
        let trace = vec![
            Request {
                id: "a".into(),
                arrival: 0,
                sequence_length: 10,
                deadline: 1,
            },
            Request {
                id: "b".into(),
                arrival: 0,
                sequence_length: 10,
                deadline: 1,
            },
        ];
        let cfg = Config {
            max_tokens: 10,
            max_items: 1,
            max_wait: 0,
            service_tokens_per_tick: 1,
            policy: Policy::Fifo,
        };
        let first = simulate(&trace, &cfg).unwrap();
        let second = simulate(&trace, &cfg).unwrap();
        assert_eq!(first.deadline_misses, 2);
        assert_eq!(first.batches.len(), 2);
        assert_eq!(
            first.batches[0].completed_at,
            second.batches[0].completed_at
        );
    }
    #[test]
    fn rejects_invalid_trace_and_token_overflow() {
        assert!(validate_trace(vec![Request {
            id: "x".into(),
            arrival: 3,
            sequence_length: 1,
            deadline: 2
        }])
        .is_err());
        let cfg = Config {
            max_tokens: 3,
            max_items: 1,
            max_wait: 0,
            service_tokens_per_tick: 1,
            policy: Policy::Fifo,
        };
        assert!(simulate(
            &[Request {
                id: "x".into(),
                arrival: 0,
                sequence_length: 4,
                deadline: 1
            }],
            &cfg
        )
        .is_err());
    }
}
