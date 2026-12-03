//! A deterministic, server-independent model of prompt prefill sharing one
//! accelerator with latency-sensitive autoregressive decode work.
//!
//! Work is expressed in arbitrary accelerator work units. Each token costs a
//! configured amount of work, and the accelerator supplies a fixed number of
//! work units per second. A dispatch incurs scheduler overhead before its
//! selected task runs. Prefill chunks and individual decode tokens are the
//! non-preemptive scheduling quanta.

use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// Stable unique identifier used to break ties between simultaneous work.
    pub id: String,
    /// Request arrival time in seconds from the scenario's time origin.
    pub arrival_seconds: f64,
    /// Number of prompt tokens to prefill. Must be nonzero.
    pub prompt_tokens: u32,
    /// Number of output decode tokens. Zero models a prefill-only request.
    pub decode_tokens: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Workload {
    pub requests: Vec<Request>,
}

/// Scalar accelerator capacity and per-token work costs.
#[derive(Clone, Debug, PartialEq)]
pub struct AcceleratorCapacity {
    /// Accelerator work units completed per second.
    pub work_per_second: f64,
    /// Work units required by each prefill token.
    pub prefill_work_per_token: f64,
    /// Work units required by each decode token.
    pub decode_work_per_token: f64,
    /// Fixed time paid before every dispatched prefill chunk or decode token.
    pub scheduler_overhead_seconds: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchedulingPolicy {
    /// Run ready decode tokens before any ready prefill chunk.
    DecodePriority,
    /// FIFO across ready decode-token and prefill-chunk quanta.
    RoundRobin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// `None` runs the entire remaining prompt as one non-preemptive task.
    /// `Some(n)` limits each prefill dispatch to at most `n` prompt tokens.
    pub chunk_tokens: Option<u32>,
    pub scheduling: SchedulingPolicy,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestMetrics {
    pub id: String,
    /// Time from arrival until the first output token is available. For a
    /// prefill-only request this is the prefill completion time.
    pub ttft_seconds: f64,
    /// Start of the first prefill service (excludes dispatch overhead).
    pub prefill_started_seconds: f64,
    pub prefill_finished_seconds: f64,
    /// Time from arrival to first prefill service, including its dispatch cost.
    pub prefill_queue_wait_seconds: f64,
    /// Time between successive output tokens. The first token is represented
    /// in TTFT and therefore has no inter-token interval.
    pub decode_itl_seconds: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Metrics {
    pub per_request: Vec<RequestMetrics>,
    pub mean_ttft_seconds: f64,
    pub p50_ttft_seconds: f64,
    pub p95_ttft_seconds: f64,
    pub max_ttft_seconds: f64,
    pub mean_decode_itl_seconds: Option<f64>,
    pub p50_decode_itl_seconds: Option<f64>,
    pub p95_decode_itl_seconds: Option<f64>,
    pub max_decode_itl_seconds: Option<f64>,
    /// Decode service time plus one scheduler dispatch, absent other work.
    pub baseline_decode_itl_seconds: f64,
    /// Maximum positive amount by which observed decode ITL exceeds baseline.
    pub max_decode_interruption_seconds: f64,
    pub run_duration_seconds: f64,
    /// Wall time from earliest request arrival to latest prompt completion.
    pub prefill_duration_seconds: f64,
    pub mean_prefill_queue_wait_seconds: f64,
    pub max_prefill_queue_wait_seconds: f64,
    pub prefill_useful_service_seconds: f64,
    pub decode_useful_service_seconds: f64,
    pub scheduler_overhead_seconds: f64,
    pub prefill_scheduler_overhead_seconds: f64,
    pub decoded_tokens: u64,
    /// Useful accelerator service divided by run duration.
    pub utilization: f64,
    /// Useful service plus scheduler overhead divided by run duration.
    pub occupied_utilization: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimError {
    EmptyWorkload,
    EmptyRequestId,
    DuplicateRequestId(String),
    InvalidArrival(String),
    ZeroPromptTokens(String),
    InvalidCapacity(&'static str),
    InvalidPolicy(&'static str),
    TimeOverflow,
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyWorkload => write!(f, "workload must contain at least one request"),
            Self::EmptyRequestId => write!(f, "request ID must not be empty"),
            Self::DuplicateRequestId(id) => write!(f, "duplicate request ID: {id}"),
            Self::InvalidArrival(id) => {
                write!(
                    f,
                    "request {id} arrival time must be finite and nonnegative"
                )
            }
            Self::ZeroPromptTokens(id) => write!(f, "request {id} prompt length must be nonzero"),
            Self::InvalidCapacity("scheduler_overhead_seconds") => write!(
                f,
                "capacity field scheduler_overhead_seconds must be finite and nonnegative"
            ),
            Self::InvalidCapacity(field) => {
                write!(f, "capacity field {field} must be finite and positive")
            }
            Self::InvalidPolicy(field) => write!(f, "policy field {field} is invalid"),
            Self::TimeOverflow => write!(f, "simulation time became non-finite"),
        }
    }
}

impl std::error::Error for SimError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskKind {
    Prefill,
    Decode,
}

#[derive(Clone, Copy, Debug)]
struct ReadyTask {
    request_index: usize,
    kind: TaskKind,
    ready_time: f64,
    enqueue_order: u64,
}

#[derive(Debug)]
struct RequestState<'a> {
    request: &'a Request,
    prompt_remaining: u32,
    decode_remaining: u32,
    prefill_started: Option<f64>,
    prefill_finished: Option<f64>,
    ttft: Option<f64>,
    last_decode_token: Option<f64>,
    decode_itl: Vec<f64>,
}

/// Run a single-accelerator discrete-event simulation.
///
/// The simulator is deterministic: simultaneous arrivals and ready work are
/// ordered by time, request ID, then task kind. Under round-robin, the ready
/// queue then preserves this insertion order. A prefill chunk or decode token
/// already dispatched runs to completion before newly arriving work is
/// considered.
pub fn simulate(
    workload: &Workload,
    capacity: &AcceleratorCapacity,
    policy: &Policy,
) -> Result<Metrics, SimError> {
    validate(workload, capacity, policy)?;

    let mut requests: Vec<&Request> = workload.requests.iter().collect();
    requests.sort_by(|a, b| {
        a.arrival_seconds
            .total_cmp(&b.arrival_seconds)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut states: Vec<RequestState<'_>> = requests
        .iter()
        .map(|request| RequestState {
            request,
            prompt_remaining: request.prompt_tokens,
            decode_remaining: request.decode_tokens,
            prefill_started: None,
            prefill_finished: None,
            ttft: None,
            last_decode_token: None,
            decode_itl: Vec::new(),
        })
        .collect();

    let mut ready = Vec::<ReadyTask>::new();
    let mut pending_ready = Vec::<(usize, TaskKind, f64)>::new();
    let mut next_arrival = 0;
    let mut enqueue_order = 0_u64;
    let mut now = 0.0;
    let mut useful_prefill = 0.0;
    let mut useful_decode = 0.0;
    let mut total_overhead = 0.0;
    let mut prefill_overhead = 0.0;
    let mut decoded_tokens = 0_u64;
    let first_arrival = requests
        .iter()
        .map(|request| request.arrival_seconds)
        .fold(f64::INFINITY, f64::min);

    while states
        .iter()
        .any(|state| state.prompt_remaining > 0 || state.decode_remaining > 0)
    {
        collect_arrivals(now, &mut next_arrival, &requests, &mut pending_ready);
        enqueue_pending(&mut pending_ready, &mut ready, &mut enqueue_order, &states);

        if ready.is_empty() {
            let Some(next) = requests.get(next_arrival) else {
                break;
            };
            now = next.arrival_seconds;
            continue;
        }

        let selected = pop_ready(&mut ready, policy.scheduling, &states);
        let request_index = selected.request_index;
        let selected_kind = selected.kind;

        let dispatch_time = now + capacity.scheduler_overhead_seconds;
        if !dispatch_time.is_finite()
            || (capacity.scheduler_overhead_seconds > 0.0 && dispatch_time <= now)
        {
            return Err(SimError::TimeOverflow);
        }
        now = dispatch_time;
        total_overhead += capacity.scheduler_overhead_seconds;
        if selected_kind == TaskKind::Prefill {
            prefill_overhead += capacity.scheduler_overhead_seconds;
        }

        let (service_seconds, tokens) = match selected_kind {
            TaskKind::Prefill => {
                let remaining = states[request_index].prompt_remaining;
                let token_limit = policy.chunk_tokens.unwrap_or(remaining);
                let tokens = remaining.min(token_limit);
                let service =
                    f64::from(tokens) * capacity.prefill_work_per_token / capacity.work_per_second;
                if states[request_index].prefill_started.is_none() {
                    states[request_index].prefill_started = Some(now);
                }
                states[request_index].prompt_remaining -= tokens;
                useful_prefill += service;
                (service, tokens)
            }
            TaskKind::Decode => {
                let service = capacity.decode_work_per_token / capacity.work_per_second;
                states[request_index].decode_remaining -= 1;
                useful_decode += service;
                (service, 1)
            }
        };
        let finish_time = now + service_seconds;
        if !service_seconds.is_finite()
            || service_seconds <= 0.0
            || !finish_time.is_finite()
            || finish_time <= now
        {
            return Err(SimError::TimeOverflow);
        }
        now = finish_time;

        match selected_kind {
            TaskKind::Prefill => {
                if tokens == 0 {
                    return Err(SimError::InvalidPolicy("chunk_tokens"));
                }
                if states[request_index].prompt_remaining > 0 {
                    pending_ready.push((request_index, TaskKind::Prefill, now));
                } else {
                    states[request_index].prefill_finished = Some(now);
                    if states[request_index].decode_remaining > 0 {
                        pending_ready.push((request_index, TaskKind::Decode, now));
                    } else {
                        states[request_index].ttft = Some(now);
                    }
                }
            }
            TaskKind::Decode => {
                decoded_tokens += 1;
                if let Some(previous) = states[request_index].last_decode_token {
                    states[request_index].decode_itl.push(now - previous);
                } else {
                    states[request_index].ttft = Some(now);
                }
                states[request_index].last_decode_token = Some(now);
                if states[request_index].decode_remaining > 0 {
                    pending_ready.push((request_index, TaskKind::Decode, now));
                }
            }
        }
    }

    let mut per_request = Vec::with_capacity(states.len());
    for state in &states {
        let finished = state.prefill_finished.ok_or(SimError::TimeOverflow)?;
        let ttft = state.ttft.ok_or(SimError::TimeOverflow)?;
        let started = state.prefill_started.ok_or(SimError::TimeOverflow)?;
        per_request.push(RequestMetrics {
            id: state.request.id.clone(),
            ttft_seconds: ttft - state.request.arrival_seconds,
            prefill_started_seconds: started,
            prefill_finished_seconds: finished,
            prefill_queue_wait_seconds: started - state.request.arrival_seconds,
            decode_itl_seconds: state.decode_itl.clone(),
        });
    }

    let ttfts: Vec<f64> = per_request
        .iter()
        .map(|metrics| metrics.ttft_seconds)
        .collect();
    let itls: Vec<f64> = per_request
        .iter()
        .flat_map(|metrics| metrics.decode_itl_seconds.iter().copied())
        .collect();
    let queue_waits: Vec<f64> = per_request
        .iter()
        .map(|metrics| metrics.prefill_queue_wait_seconds)
        .collect();
    let last_prefill = per_request
        .iter()
        .map(|metrics| metrics.prefill_finished_seconds)
        .fold(f64::NEG_INFINITY, f64::max);
    let run_duration = now - first_arrival;
    if run_duration <= 0.0 || !run_duration.is_finite() {
        return Err(SimError::TimeOverflow);
    }
    let prefill_duration = last_prefill - first_arrival;
    let useful_service = useful_prefill + useful_decode;
    let occupied = useful_service + total_overhead;
    let baseline_decode_itl = capacity.decode_work_per_token / capacity.work_per_second
        + capacity.scheduler_overhead_seconds;
    let max_itl = optional_percentile(&itls, 1.0).unwrap_or(baseline_decode_itl);

    Ok(Metrics {
        per_request,
        mean_ttft_seconds: mean(&ttfts),
        p50_ttft_seconds: percentile(&ttfts, 0.50),
        p95_ttft_seconds: percentile(&ttfts, 0.95),
        max_ttft_seconds: percentile(&ttfts, 1.0),
        mean_decode_itl_seconds: optional_mean(&itls),
        p50_decode_itl_seconds: optional_percentile(&itls, 0.50),
        p95_decode_itl_seconds: optional_percentile(&itls, 0.95),
        max_decode_itl_seconds: optional_percentile(&itls, 1.0),
        baseline_decode_itl_seconds: baseline_decode_itl,
        max_decode_interruption_seconds: (max_itl - baseline_decode_itl).max(0.0),
        run_duration_seconds: run_duration,
        prefill_duration_seconds: prefill_duration,
        mean_prefill_queue_wait_seconds: mean(&queue_waits),
        max_prefill_queue_wait_seconds: percentile(&queue_waits, 1.0),
        prefill_useful_service_seconds: useful_prefill,
        decode_useful_service_seconds: useful_decode,
        scheduler_overhead_seconds: total_overhead,
        prefill_scheduler_overhead_seconds: prefill_overhead,
        decoded_tokens,
        utilization: useful_service / run_duration,
        occupied_utilization: occupied / run_duration,
    })
}

fn validate(
    workload: &Workload,
    capacity: &AcceleratorCapacity,
    policy: &Policy,
) -> Result<(), SimError> {
    if workload.requests.is_empty() {
        return Err(SimError::EmptyWorkload);
    }
    for (field, value) in [
        ("work_per_second", capacity.work_per_second),
        ("prefill_work_per_token", capacity.prefill_work_per_token),
        ("decode_work_per_token", capacity.decode_work_per_token),
    ] {
        if !value.is_finite() || value <= 0.0 {
            return Err(SimError::InvalidCapacity(field));
        }
    }
    if !capacity.scheduler_overhead_seconds.is_finite() || capacity.scheduler_overhead_seconds < 0.0
    {
        return Err(SimError::InvalidCapacity("scheduler_overhead_seconds"));
    }
    if policy.chunk_tokens == Some(0) {
        return Err(SimError::InvalidPolicy("chunk_tokens"));
    }

    let mut ids = workload
        .requests
        .iter()
        .map(|request| request.id.as_str())
        .collect::<Vec<_>>();
    for request in &workload.requests {
        if request.id.trim().is_empty() {
            return Err(SimError::EmptyRequestId);
        }
        if !request.arrival_seconds.is_finite() || request.arrival_seconds < 0.0 {
            return Err(SimError::InvalidArrival(request.id.clone()));
        }
        if request.prompt_tokens == 0 {
            return Err(SimError::ZeroPromptTokens(request.id.clone()));
        }
    }
    ids.sort_unstable();
    if let Some(pair) = ids.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(SimError::DuplicateRequestId(pair[0].to_string()));
    }
    Ok(())
}

fn collect_arrivals(
    now: f64,
    next_arrival: &mut usize,
    requests: &[&Request],
    pending: &mut Vec<(usize, TaskKind, f64)>,
) {
    let first = *next_arrival;
    while *next_arrival < requests.len() && requests[*next_arrival].arrival_seconds <= now {
        *next_arrival += 1;
    }
    for (index, request) in requests.iter().enumerate().take(*next_arrival).skip(first) {
        pending.push((index, TaskKind::Prefill, request.arrival_seconds));
    }
}

fn enqueue_pending(
    pending: &mut Vec<(usize, TaskKind, f64)>,
    ready: &mut Vec<ReadyTask>,
    enqueue_order: &mut u64,
    states: &[RequestState<'_>],
) {
    pending.sort_by(
        |(left_index, left_kind, left_time), (right_index, right_kind, right_time)| {
            left_time
                .total_cmp(right_time)
                .then_with(|| {
                    states[*left_index]
                        .request
                        .id
                        .cmp(&states[*right_index].request.id)
                })
                .then_with(|| match (left_kind, right_kind) {
                    (TaskKind::Decode, TaskKind::Prefill) => Ordering::Less,
                    (TaskKind::Prefill, TaskKind::Decode) => Ordering::Greater,
                    _ => Ordering::Equal,
                })
        },
    );
    for (request_index, kind, ready_time) in pending.drain(..) {
        ready.push(ReadyTask {
            request_index,
            kind,
            ready_time,
            enqueue_order: *enqueue_order,
        });
        *enqueue_order += 1;
    }
}

fn pop_ready(
    ready: &mut Vec<ReadyTask>,
    scheduling: SchedulingPolicy,
    states: &[RequestState<'_>],
) -> ReadyTask {
    let ordering = |left: &ReadyTask, right: &ReadyTask| {
        left.ready_time
            .total_cmp(&right.ready_time)
            .then_with(|| {
                states[left.request_index]
                    .request
                    .id
                    .cmp(&states[right.request_index].request.id)
            })
            .then_with(|| match (left.kind, right.kind) {
                (TaskKind::Decode, TaskKind::Prefill) => Ordering::Less,
                (TaskKind::Prefill, TaskKind::Decode) => Ordering::Greater,
                _ => left.enqueue_order.cmp(&right.enqueue_order),
            })
    };
    let selected = match scheduling {
        SchedulingPolicy::RoundRobin => ready
            .iter()
            .enumerate()
            .min_by_key(|(_, task)| task.enqueue_order)
            .map(|(index, _)| index)
            .expect("ready task exists"),
        SchedulingPolicy::DecodePriority => ready
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| {
                let priority = |task: &ReadyTask| match task.kind {
                    TaskKind::Decode => 0_u8,
                    TaskKind::Prefill => 1_u8,
                };
                priority(left)
                    .cmp(&priority(right))
                    .then_with(|| ordering(left, right))
            })
            .map(|(index, _)| index)
            .expect("ready task exists"),
    };
    ready.swap_remove(selected)
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn optional_mean(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| mean(values))
}

/// Nearest-rank percentile: p95 selects `ceil(0.95 * n)` in sorted order.
fn percentile(values: &[f64], quantile: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = ((quantile * sorted.len() as f64).ceil() as usize).max(1);
    sorted[rank - 1]
}

fn optional_percentile(values: &[f64], quantile: f64) -> Option<f64> {
    (!values.is_empty()).then(|| percentile(values, quantile))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capacity() -> AcceleratorCapacity {
        AcceleratorCapacity {
            work_per_second: 100.0,
            prefill_work_per_token: 1.0,
            decode_work_per_token: 1.0,
            scheduler_overhead_seconds: 0.001,
        }
    }

    fn req(id: &str, arrival_seconds: f64, prompt_tokens: u32, decode_tokens: u32) -> Request {
        Request {
            id: id.to_string(),
            arrival_seconds,
            prompt_tokens,
            decode_tokens,
        }
    }

    #[test]
    fn chunking_bounds_prefill_blocking_and_reports_its_cost() {
        let workload = Workload {
            requests: vec![req("decode", 0.0, 1, 8), req("prompt", 0.03, 100, 1)],
        };
        let unchunked = simulate(
            &workload,
            &capacity(),
            &Policy {
                chunk_tokens: None,
                scheduling: SchedulingPolicy::RoundRobin,
            },
        )
        .unwrap();
        let chunked = simulate(
            &workload,
            &capacity(),
            &Policy {
                chunk_tokens: Some(10),
                scheduling: SchedulingPolicy::RoundRobin,
            },
        )
        .unwrap();

        assert!(unchunked.max_decode_interruption_seconds > 0.8);
        assert!(chunked.max_decode_interruption_seconds <= 0.102);
        assert!(chunked.prefill_scheduler_overhead_seconds > 0.001);
        assert!(chunked.prefill_finished_seconds() > unchunked.prefill_finished_seconds());
        assert!(chunked.occupied_utilization <= 1.0 + 1e-9);
    }

    #[test]
    fn rejects_invalid_and_ambiguous_inputs() {
        let duplicate = Workload {
            requests: vec![req("same", 0.0, 1, 1), req("same", 1.0, 1, 1)],
        };
        assert_eq!(
            simulate(
                &duplicate,
                &capacity(),
                &Policy {
                    chunk_tokens: Some(0),
                    scheduling: SchedulingPolicy::DecodePriority,
                }
            ),
            Err(SimError::InvalidPolicy("chunk_tokens"))
        );

        let invalid = Workload {
            requests: vec![req("zero", 0.0, 0, 1)],
        };
        assert!(matches!(
            simulate(
                &invalid,
                &capacity(),
                &Policy {
                    chunk_tokens: None,
                    scheduling: SchedulingPolicy::DecodePriority,
                }
            ),
            Err(SimError::ZeroPromptTokens(_))
        ));
        let duplicate_policy = Policy {
            chunk_tokens: Some(1),
            scheduling: SchedulingPolicy::RoundRobin,
        };
        assert!(matches!(
            simulate(&duplicate, &capacity(), &duplicate_policy),
            Err(SimError::DuplicateRequestId(_))
        ));

        let mut invalid_capacity = capacity();
        invalid_capacity.work_per_second = 0.0;
        assert!(matches!(
            simulate(
                &Workload {
                    requests: vec![req("ok", 0.0, 1, 1)]
                },
                &invalid_capacity,
                &duplicate_policy
            ),
            Err(SimError::InvalidCapacity("work_per_second"))
        ));

        let invalid_arrival = Workload {
            requests: vec![req("nan", f64::NAN, 1, 1)],
        };
        assert!(matches!(
            simulate(&invalid_arrival, &capacity(), &duplicate_policy),
            Err(SimError::InvalidArrival(_))
        ));
    }

    #[test]
    fn decode_priority_keeps_ready_decode_ahead_of_prefill_between_chunks() {
        let workload = Workload {
            requests: vec![req("decode", 0.0, 1, 5), req("prompt", 0.015, 20, 1)],
        };
        let result = simulate(
            &workload,
            &capacity(),
            &Policy {
                chunk_tokens: Some(2),
                scheduling: SchedulingPolicy::DecodePriority,
            },
        )
        .unwrap();
        assert!(result.max_decode_interruption_seconds <= 0.022);
        assert!(result.utilization > 0.9);
        assert!(result.occupied_utilization >= result.utilization);
    }

    impl Metrics {
        fn prefill_finished_seconds(&self) -> f64 {
            self.per_request
                .iter()
                .find(|request| request.id == "prompt")
                .unwrap()
                .prefill_finished_seconds
        }
    }
}
