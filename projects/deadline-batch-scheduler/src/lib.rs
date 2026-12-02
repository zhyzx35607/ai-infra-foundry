use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_REQUESTS: usize = 100_000;
pub const MAX_MODELS: usize = 256;
pub const MAX_ID_BYTES: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub arrival: u64,
    pub tokens: u32,
    pub deadline: u64,
    pub model: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceProfile {
    pub base_time: u64,
    pub per_token_time: u64,
}

impl ServiceProfile {
    pub fn duration(&self, tokens: u64) -> u64 {
        self.base_time
            .saturating_add(self.per_token_time.saturating_mul(tokens))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Workload {
    pub requests: Vec<Request>,
    pub service_profiles: BTreeMap<String, ServiceProfile>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    EarliestDeadlineFirst,
    BoundedWait,
}

impl Policy {
    pub fn name(self) -> &'static str {
        match self {
            Self::Fifo => "fifo",
            Self::EarliestDeadlineFirst => "earliest_deadline_first",
            Self::BoundedWait => "bounded_wait",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub requests: usize,
    pub batches: usize,
    pub completion_latency_p50: f64,
    pub completion_latency_p95: f64,
    pub completion_latency_p99: f64,
    pub deadline_misses: usize,
    pub batch_utilization: f64,
    pub max_queue_wait: u64,
    pub starved_requests: usize,
    pub elapsed_time: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PolicyReport {
    pub policy: Policy,
    pub metrics: Metrics,
}

pub fn parse_workload(input: &str) -> Result<Workload> {
    ensure!(
        input.len() <= MAX_INPUT_BYTES,
        "input exceeds {MAX_INPUT_BYTES} bytes"
    );
    let workload: Workload = serde_json::from_str(input).context("invalid workload JSON")?;
    validate_workload(&workload)?;
    Ok(workload)
}

pub fn validate_workload(workload: &Workload) -> Result<()> {
    ensure!(workload.requests.len() <= MAX_REQUESTS, "too many requests");
    ensure!(
        workload.service_profiles.len() <= MAX_MODELS,
        "too many service profiles"
    );
    for (model, profile) in &workload.service_profiles {
        ensure!(
            !model.is_empty() && model.len() <= MAX_ID_BYTES,
            "invalid model name"
        );
        ensure!(
            profile.base_time > 0,
            "model {model} base_time must be positive"
        );
    }
    let mut ids = HashSet::with_capacity(workload.requests.len());
    for request in &workload.requests {
        ensure!(
            !request.id.is_empty() && request.id.len() <= MAX_ID_BYTES,
            "invalid request id"
        );
        ensure!(
            ids.insert(request.id.as_str()),
            "duplicate request id {}",
            request.id
        );
        ensure!(request.tokens > 0, "request {} has zero tokens", request.id);
        ensure!(
            request.deadline >= request.arrival,
            "request {} deadline precedes arrival",
            request.id
        );
        ensure!(
            workload.service_profiles.contains_key(&request.model),
            "no service profile for {}",
            request.model
        );
    }
    Ok(())
}

pub fn simulate(
    workload: &Workload,
    policy: Policy,
    max_batch_size: usize,
    max_wait: u64,
) -> Result<Metrics> {
    validate_workload(workload)?;
    ensure!(max_batch_size > 0, "max_batch_size must be positive");
    let mut arrivals: Vec<(usize, &Request)> = workload.requests.iter().enumerate().collect();
    arrivals.sort_by_key(|(sequence, request)| (request.arrival, *sequence));
    let mut completed_latencies = Vec::with_capacity(arrivals.len());
    let mut deadline_misses = 0usize;
    let mut waits = Vec::with_capacity(arrivals.len());
    let mut batches = 0usize;
    let mut slots_used = 0usize;
    let mut now = arrivals.first().map_or(0, |(_, r)| r.arrival);
    let mut next = 0;
    let mut queue: Vec<(usize, &Request)> = Vec::new();
    while next < arrivals.len() || !queue.is_empty() {
        if queue.is_empty() && next < arrivals.len() {
            now = now.max(arrivals[next].1.arrival);
        }
        while next < arrivals.len() && arrivals[next].1.arrival <= now {
            queue.push(arrivals[next]);
            next += 1;
        }
        let ready_at = match policy {
            Policy::BoundedWait => queue
                .iter()
                .map(|(_, request)| {
                    request
                        .arrival
                        .saturating_add(max_wait)
                        .min(request.deadline)
                })
                .min()
                .unwrap_or(now),
            Policy::Fifo | Policy::EarliestDeadlineFirst => now,
        };
        if now < ready_at {
            now = ready_at;
            while next < arrivals.len() && arrivals[next].1.arrival <= now {
                queue.push(arrivals[next]);
                next += 1;
            }
        }

        let first_index = choose_request(&queue, policy, now);
        let model = queue[first_index].1.model.as_str();
        let mut members = Vec::with_capacity(max_batch_size);
        let mut remaining = Vec::with_capacity(queue.len());
        for item in queue.drain(..) {
            if item.1.model == model && members.len() < max_batch_size {
                members.push(item);
            } else {
                remaining.push(item);
            }
        }
        queue = remaining;
        let total_tokens: u64 = members
            .iter()
            .map(|(_, request)| u64::from(request.tokens))
            .sum();
        let profile = &workload.service_profiles[model];
        let duration = profile.duration(total_tokens);
        let completion = now.saturating_add(duration);
        for (_, request) in &members {
            let wait = now.saturating_sub(request.arrival);
            waits.push(wait);
            completed_latencies.push(completion.saturating_sub(request.arrival));
            if completion > request.deadline {
                deadline_misses += 1;
            }
        }
        batches += 1;
        slots_used += members.len();
        now = completion;
    }
    completed_latencies.sort_unstable();
    waits.sort_unstable();
    let request_count = workload.requests.len();
    let latency = |percentile: f64| percentile_value(&completed_latencies, percentile);
    let elapsed_time = if request_count == 0 {
        0
    } else {
        now.saturating_sub(arrivals[0].1.arrival)
    };
    Ok(Metrics {
        requests: request_count,
        batches,
        completion_latency_p50: latency(0.50),
        completion_latency_p95: latency(0.95),
        completion_latency_p99: latency(0.99),
        deadline_misses,
        batch_utilization: if batches == 0 {
            0.0
        } else {
            slots_used as f64 / (batches * max_batch_size) as f64
        },
        max_queue_wait: waits.last().copied().unwrap_or(0),
        starved_requests: waits
            .iter()
            .filter(|&&wait| max_wait > 0 && wait >= max_wait)
            .count(),
        elapsed_time,
    })
}

fn choose_request(queue: &[(usize, &Request)], policy: Policy, now: u64) -> usize {
    let key = |(sequence, request): &(usize, &Request)| match policy {
        Policy::Fifo => (request.arrival, 0, *sequence),
        Policy::EarliestDeadlineFirst => (request.deadline, request.arrival, *sequence),
        Policy::BoundedWait => {
            let waiting = now.saturating_sub(request.arrival);
            (request.deadline, u64::MAX - waiting, *sequence)
        }
    };
    (0..queue.len())
        .min_by_key(|&index| key(&queue[index]))
        .unwrap_or(0)
}

fn percentile_value(sorted: &[u64], percentile: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * percentile).ceil() as usize;
    sorted[index] as f64
}

pub fn compare(
    workload: &Workload,
    max_batch_size: usize,
    max_wait: u64,
) -> Result<Vec<PolicyReport>> {
    [
        Policy::Fifo,
        Policy::EarliestDeadlineFirst,
        Policy::BoundedWait,
    ]
    .into_iter()
    .map(|policy| {
        Ok(PolicyReport {
            policy,
            metrics: simulate(workload, policy, max_batch_size, max_wait)?,
        })
    })
    .collect()
}

pub fn synthetic_burst(seed: u64, count: usize, burst_count: usize) -> Result<Workload> {
    ensure!(count <= MAX_REQUESTS, "too many requests");
    ensure!(burst_count > 0, "burst_count must be positive");
    let mut state = seed;
    let mut requests = Vec::with_capacity(count);
    for index in 0..count {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let burst = index % burst_count;
        let arrival = (burst as u64)
            .saturating_mul(10)
            .saturating_add((state >> 32) % 3);
        let tokens = 1 + ((state >> 16) % 32) as u32;
        let slack = 4 + ((state >> 40) % 80);
        requests.push(Request {
            id: format!("req-{index:06}"),
            arrival,
            tokens,
            deadline: arrival.saturating_add(slack),
            model: if state & 1 == 0 { "model-a" } else { "model-b" }.into(),
        });
    }
    let workload = Workload {
        requests,
        service_profiles: BTreeMap::from([
            (
                "model-a".into(),
                ServiceProfile {
                    base_time: 2,
                    per_token_time: 1,
                },
            ),
            (
                "model-b".into(),
                ServiceProfile {
                    base_time: 3,
                    per_token_time: 1,
                },
            ),
        ]),
    };
    validate_workload(&workload)?;
    Ok(workload)
}

pub fn serialize_report(reports: &[PolicyReport]) -> Result<String> {
    serde_json::to_string_pretty(reports).context("serialize report")
}

pub fn ensure_input_size(size: usize) -> Result<()> {
    if size > MAX_INPUT_BYTES {
        bail!("input exceeds {MAX_INPUT_BYTES} bytes");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workload() -> Workload {
        Workload {
            requests: vec![
                Request {
                    id: "a".into(),
                    arrival: 0,
                    tokens: 2,
                    deadline: 20,
                    model: "m".into(),
                },
                Request {
                    id: "b".into(),
                    arrival: 1,
                    tokens: 2,
                    deadline: 4,
                    model: "m".into(),
                },
                Request {
                    id: "c".into(),
                    arrival: 1,
                    tokens: 1,
                    deadline: 20,
                    model: "m".into(),
                },
            ],
            service_profiles: BTreeMap::from([(
                "m".into(),
                ServiceProfile {
                    base_time: 1,
                    per_token_time: 1,
                },
            )]),
        }
    }

    #[test]
    fn policies_batch_and_report_latency_deadlines_and_waits() {
        let reports = compare(&workload(), 2, 3).unwrap();
        assert_eq!(reports.len(), 3);
        assert_eq!(reports[0].metrics.batches, 2);
        assert!(reports[0].metrics.deadline_misses > 0);
        assert_eq!(reports[2].metrics.batch_utilization, 0.75);
        assert!(reports
            .iter()
            .all(|report| report.metrics.completion_latency_p95
                >= report.metrics.completion_latency_p50));
    }

    #[test]
    fn parser_rejects_duplicate_ids_and_unknown_models() {
        let duplicate = Workload {
            requests: vec![
                workload().requests[0].clone(),
                workload().requests[0].clone(),
            ],
            ..workload()
        };
        assert!(validate_workload(&duplicate).is_err());
        let mut unknown = workload();
        unknown.requests[0].model = "missing".into();
        assert!(validate_workload(&unknown).is_err());
    }

    #[test]
    fn synthetic_bursts_are_seeded_and_bounded() {
        assert_eq!(
            synthetic_burst(9, 50, 4).unwrap(),
            synthetic_burst(9, 50, 4).unwrap()
        );
        assert!(synthetic_burst(9, MAX_REQUESTS + 1, 4).is_err());
    }
}
