use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    EarliestDeadlineFirst,
    DeadlineAware,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub id: u64,
    pub arrival: u64,
    pub service: u64,
    pub deadline: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario {
    pub seed: u64,
    pub workers: usize,
    pub queue_capacity: usize,
    pub requests: Vec<Request>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    DeadlineMiss,
    RejectedQueueFull,
    RejectedDeadline,
}

#[derive(Clone, Debug, Serialize)]
pub struct RequestOutcome {
    pub id: u64,
    pub arrival: u64,
    pub service: u64,
    pub deadline: u64,
    pub started_at: Option<u64>,
    pub completed_at: Option<u64>,
    pub latency: Option<u64>,
    pub status: Status,
}

#[derive(Clone, Debug, Serialize)]
pub struct TraceEvent {
    pub at: u64,
    pub kind: String,
    pub request_id: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub policy: Policy,
    pub seed: u64,
    pub requests: usize,
    pub completed: usize,
    pub deadline_misses: usize,
    pub rejections: usize,
    pub queue_full_rejections: usize,
    pub deadline_rejections: usize,
    pub shed_work: u64,
    pub utilization: f64,
    pub latency_p50: Option<u64>,
    pub latency_p95: Option<u64>,
    pub latency_p99: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ResultSet {
    pub summary: Summary,
    pub outcomes: Vec<RequestOutcome>,
    pub events: Vec<TraceEvent>,
}

pub fn validate(s: &Scenario) -> Result<(), String> {
    if s.workers == 0 {
        return Err("workers must be positive".into());
    }
    if s.requests.len() > 1_000_000 {
        return Err("request count exceeds 1000000".into());
    }
    let mut ids = std::collections::HashSet::new();
    for r in &s.requests {
        if !ids.insert(r.id) {
            return Err(format!("duplicate request id {}", r.id));
        }
        if r.service == 0 {
            return Err(format!("request {} has zero service time", r.id));
        }
        if r.deadline < r.arrival {
            return Err(format!("request {} deadline precedes arrival", r.id));
        }
        if r.arrival.checked_add(r.service).is_none() {
            return Err(format!("request {} service time overflows", r.id));
        }
    }
    Ok(())
}

pub fn simulate(s: &Scenario, policy: Policy) -> Result<ResultSet, String> {
    validate(s)?;
    let n = s.requests.len();
    let mut outcomes = s
        .requests
        .iter()
        .map(|r| RequestOutcome {
            id: r.id,
            arrival: r.arrival,
            service: r.service,
            deadline: r.deadline,
            started_at: None,
            completed_at: None,
            latency: None,
            status: Status::RejectedQueueFull,
        })
        .collect::<Vec<_>>();
    let mut events = Vec::new();
    let mut queue = Vec::<usize>::new();
    let mut active = HashMap::<usize, u64>::new();
    let mut calendar = BinaryHeap::<Reverse<(u64, u8, usize)>>::new();
    for (i, r) in s.requests.iter().enumerate() {
        calendar.push(Reverse((r.arrival, 2, i)));
    }
    let mut now = 0u64;
    let mut done = 0usize;
    let mut queue_rejects = 0;
    let mut deadline_rejects = 0;
    let mut shed_work = 0u64;
    while let Some(Reverse((at, kind, idx))) = calendar.pop() {
        now = at;
        match kind {
            0 => {
                let r = &s.requests[idx];
                if active.remove(&idx).is_some() {
                    done += 1;
                    outcomes[idx].completed_at = Some(at);
                    outcomes[idx].latency = Some(at - r.arrival);
                    outcomes[idx].status = if at <= r.deadline {
                        Status::Completed
                    } else {
                        Status::DeadlineMiss
                    };
                    events.push(TraceEvent {
                        at,
                        kind: if at <= r.deadline {
                            "completed"
                        } else {
                            "deadline_miss"
                        }
                        .into(),
                        request_id: r.id,
                    });
                    dispatch(
                        at,
                        s,
                        policy,
                        &mut queue,
                        &mut active,
                        &mut outcomes,
                        &mut calendar,
                        &mut events,
                    );
                }
            }
            1 => {
                // Deadline timer: queued requests are shed; running requests continue and are accounted as misses on completion.
                if queue.contains(&idx) {
                    queue.retain(|&x| x != idx);
                    outcomes[idx].status = Status::DeadlineMiss;
                    shed_work += s.requests[idx].service;
                    events.push(TraceEvent {
                        at,
                        kind: "expired_in_queue".into(),
                        request_id: s.requests[idx].id,
                    });
                } else if active.contains_key(&idx) {
                    events.push(TraceEvent {
                        at,
                        kind: "deadline_expired_in_service".into(),
                        request_id: s.requests[idx].id,
                    });
                }
            }
            _ => {
                let r = &s.requests[idx];
                events.push(TraceEvent {
                    at,
                    kind: "arrival".into(),
                    request_id: r.id,
                });
                calendar.push(Reverse((r.deadline, 1, idx)));
                if policy == Policy::DeadlineAware
                    && predicted_finish(idx, at, s, &queue, &active) > r.deadline
                {
                    outcomes[idx].status = Status::RejectedDeadline;
                    deadline_rejects += 1;
                    shed_work += r.service;
                    events.push(TraceEvent {
                        at,
                        kind: "rejected_deadline".into(),
                        request_id: r.id,
                    });
                } else if active.len() < s.workers {
                    start(
                        idx,
                        at,
                        s,
                        &mut active,
                        &mut outcomes,
                        &mut calendar,
                        &mut events,
                    );
                } else if queue.len() < s.queue_capacity {
                    queue.push(idx);
                } else {
                    outcomes[idx].status = Status::RejectedQueueFull;
                    queue_rejects += 1;
                    shed_work += r.service;
                    events.push(TraceEvent {
                        at,
                        kind: "rejected_queue_full".into(),
                        request_id: r.id,
                    });
                }
            }
        }
    }
    // Active requests can finish after the last expiration only if completion events remain; completion is always scheduled.
    let _ = (done, now);
    outcomes.sort_by_key(|o| o.id);
    let mut latencies = outcomes
        .iter()
        .filter_map(|o| {
            if matches!(o.status, Status::Completed | Status::DeadlineMiss) {
                o.latency
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    latencies.sort_unstable();
    let completed = outcomes
        .iter()
        .filter(|o| matches!(o.status, Status::Completed))
        .count();
    let misses = outcomes
        .iter()
        .filter(|o| matches!(o.status, Status::DeadlineMiss))
        .count();
    let rejected = queue_rejects + deadline_rejects;
    let total_time = s
        .requests
        .iter()
        .map(|r| r.arrival)
        .max()
        .unwrap_or(0)
        .max(events.iter().map(|e| e.at).max().unwrap_or(0));
    let busy_ticks = outcomes
        .iter()
        .filter_map(|o| {
            o.started_at
                .map(|st| o.service.min(total_time.saturating_sub(st)))
        })
        .sum::<u64>();
    let utilization = if total_time == 0 {
        0.0
    } else {
        busy_ticks as f64 / (total_time as f64 * s.workers as f64)
    };
    let summary = Summary {
        policy,
        seed: s.seed,
        requests: n,
        completed,
        deadline_misses: misses,
        rejections: rejected,
        queue_full_rejections: queue_rejects,
        deadline_rejections: deadline_rejects,
        shed_work,
        utilization,
        latency_p50: percentile(&latencies, 50),
        latency_p95: percentile(&latencies, 95),
        latency_p99: percentile(&latencies, 99),
    };
    events.sort_by_key(|e| (e.at, e.request_id, e.kind.clone()));
    Ok(ResultSet {
        summary,
        outcomes,
        events,
    })
}

fn percentile(v: &[u64], p: usize) -> Option<u64> {
    if v.is_empty() {
        None
    } else {
        Some(v[((v.len() - 1) * p).div_ceil(100)])
    }
}
fn predicted_finish(
    idx: usize,
    now: u64,
    s: &Scenario,
    q: &[usize],
    active: &HashMap<usize, u64>,
) -> u64 {
    let mut remaining = active
        .values()
        .map(|&end| end.saturating_sub(now))
        .collect::<Vec<_>>();
    remaining.sort_unstable();
    let mut free = vec![now; s.workers];
    for (slot, r) in remaining.into_iter().enumerate() {
        if slot < free.len() {
            free[slot] = now + r;
        }
    }
    for &i in q.iter().chain(std::iter::once(&idx)) {
        let slot = free
            .iter()
            .enumerate()
            .min_by_key(|(_, t)| **t)
            .map(|(j, _)| j)
            .unwrap_or(0);
        free[slot] = free[slot].max(now) + s.requests[i].service;
    }
    *free.iter().max().unwrap_or(&now)
}
fn start(
    idx: usize,
    at: u64,
    s: &Scenario,
    active: &mut HashMap<usize, u64>,
    out: &mut [RequestOutcome],
    cal: &mut BinaryHeap<Reverse<(u64, u8, usize)>>,
    trace: &mut Vec<TraceEvent>,
) {
    let end = at + s.requests[idx].service;
    active.insert(idx, end);
    out[idx].started_at = Some(at);
    cal.push(Reverse((end, 0, idx)));
    trace.push(TraceEvent {
        at,
        kind: "started".into(),
        request_id: s.requests[idx].id,
    });
}
#[allow(clippy::too_many_arguments)]
fn dispatch(
    at: u64,
    s: &Scenario,
    p: Policy,
    q: &mut Vec<usize>,
    active: &mut HashMap<usize, u64>,
    out: &mut [RequestOutcome],
    cal: &mut BinaryHeap<Reverse<(u64, u8, usize)>>,
    trace: &mut Vec<TraceEvent>,
) {
    while active.len() < s.workers && !q.is_empty() {
        let pos = match p {
            Policy::Fifo | Policy::DeadlineAware => 0,
            Policy::EarliestDeadlineFirst => q
                .iter()
                .enumerate()
                .min_by_key(|(_, i)| (s.requests[**i].deadline, s.requests[**i].id))
                .map(|(j, _)| j)
                .unwrap_or(0),
        };
        let i = q.remove(pos);
        start(i, at, s, active, out, cal, trace);
    }
}

/// Deterministic SplitMix64 generator with bounded uniform interarrival, service, and deadline samples.
#[derive(Clone, Copy, Debug)]
pub struct WorkloadConfig {
    pub seed: u64,
    pub count: usize,
    pub workers: usize,
    pub queue_capacity: usize,
    pub arrival_rate: u64,
    pub service_min: u64,
    pub service_max: u64,
    pub deadline_after: u64,
}

pub fn seeded_scenario(config: WorkloadConfig) -> Result<Scenario, String> {
    let WorkloadConfig {
        seed,
        count,
        workers,
        queue_capacity,
        arrival_rate,
        service_min,
        service_max,
        deadline_after,
    } = config;
    if workers == 0
        || arrival_rate == 0
        || service_min == 0
        || service_max < service_min
        || deadline_after == 0
    {
        return Err(
            "workers, arrival rate, service bounds, and deadline must be positive and valid".into(),
        );
    }
    if count > 1_000_000 {
        return Err("request count exceeds 1000000".into());
    }
    let mut rng = seed;
    let mut next = || {
        rng = rng.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    };
    let mut at = 0u64;
    let mut requests = Vec::with_capacity(count);
    for id in 0..count {
        if id > 0 {
            at = at.saturating_add(1 + next() % arrival_rate);
        }
        let service = service_min + next() % (service_max - service_min + 1);
        let budget = 1 + next() % deadline_after;
        requests.push(Request {
            id: id as u64,
            arrival: at,
            service,
            deadline: at.saturating_add(budget),
        });
    }
    Ok(Scenario {
        seed,
        workers,
        queue_capacity,
        requests,
    })
}

pub fn compare(s: &Scenario) -> Result<Vec<ResultSet>, String> {
    [
        Policy::Fifo,
        Policy::EarliestDeadlineFirst,
        Policy::DeadlineAware,
    ]
    .into_iter()
    .map(|p| simulate(s, p))
    .collect()
}

pub fn jsonl_trace(result: &ResultSet) -> Result<Vec<String>, String> {
    result
        .events
        .iter()
        .map(|e| serde_json::to_string(e).map_err(|x| x.to_string()))
        .collect()
}
