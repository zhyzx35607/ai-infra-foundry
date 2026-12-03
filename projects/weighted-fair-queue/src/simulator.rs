//! Deterministic event-driven simulation for the in-memory scheduler.
//!
//! Clock values and request costs use the same integer unit. At a shared
//! timestamp, queued cancellations are observed first, then completed work,
//! then arrivals; free workers are assigned only after all three event types
//! have been applied. Worker indices and lexical request IDs break ties.

use crate::fairness::{latency_percentiles, weighted_jain_index};
use crate::{CancellationToken, QueueDiagnostics, Request, Scheduler, SchedulerConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

/// Complete input for a reproducible virtual-clock run.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SimulationInput {
    /// Number of concurrently available workers; must be positive.
    #[serde(default = "default_workers")]
    pub workers: usize,
    /// Queue admission, deadline, and scheduling settings.
    #[serde(default)]
    pub scheduler: SchedulerConfig,
    /// Tenant service weights. Every arrival must name a configured tenant.
    #[serde(default)]
    pub tenants: Vec<TenantWeight>,
    /// Arrivals may be in any order; the simulator orders them by time and ID.
    #[serde(default)]
    pub arrivals: Vec<SimArrival>,
}

impl Default for SimulationInput {
    fn default() -> Self {
        Self {
            workers: default_workers(),
            scheduler: SchedulerConfig::default(),
            tenants: Vec::new(),
            arrivals: Vec::new(),
        }
    }
}

fn default_workers() -> usize {
    1
}

/// A tenant and its positive relative service weight.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TenantWeight {
    pub tenant: String,
    pub weight: u32,
}

/// One request arrival and optional cancellation time.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SimArrival {
    pub at: u64,
    pub id: String,
    pub tenant: String,
    pub cost: u64,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub deadline: Option<u64>,
    /// Cancels work while it is waiting. Once a worker has started the item,
    /// cancellation does not interrupt its predicted service interval.
    #[serde(default)]
    pub cancel_at: Option<u64>,
}

/// Result of a single simulated request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobOutcomeStatus {
    Pending,
    Running,
    Served,
    Cancelled,
    Expired,
    Rejected,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct JobOutcome {
    pub id: String,
    pub tenant: String,
    pub status: JobOutcomeStatus,
    pub arrival_at: u64,
    pub cancel_requested_at: Option<u64>,
    pub cancelled_at: Option<u64>,
    pub started_at: Option<u64>,
    pub completed_at: Option<u64>,
    /// Time spent waiting after arrival, measured at service start.
    pub queue_wait: Option<u64>,
    /// End-to-end latency from arrival through completion.
    pub latency: Option<u64>,
    /// Completion time past the requested deadline, or zero when on time.
    pub lateness: Option<u64>,
}

/// Per-tenant latency percentiles use one-based nearest-rank semantics.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LatencySummary {
    pub p50: Option<u64>,
    pub p95: Option<u64>,
    pub p99: Option<u64>,
}

/// Aggregate workload and latency results for one tenant.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TenantReport {
    pub tenant: String,
    pub weight: u32,
    pub submitted: u64,
    pub admitted: u64,
    pub served: u64,
    pub cancelled: u64,
    pub expired: u64,
    pub rejected: u64,
    pub service_cost: u64,
    pub mean_latency: Option<f64>,
    pub latency: LatencySummary,
}

/// Event trace entry. Entries are emitted in deterministic simulation order.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceEvent {
    pub at: u64,
    pub kind: TraceKind,
    pub id: String,
    pub tenant: String,
    pub worker: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceKind {
    Arrival,
    CancellationRequested,
    Start,
    Complete,
    Cancelled,
    Expired,
    Rejected,
}

/// Final output from one simulation. Jain's index compares service cost
/// normalized by weight across every configured tenant.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SimulationReport {
    pub finished_at: u64,
    pub outcomes: Vec<JobOutcome>,
    pub tenants: Vec<TenantReport>,
    pub trace: Vec<TraceEvent>,
    pub diagnostics: QueueDiagnostics,
    pub weighted_jain_index: f64,
}

/// Invalid simulator configuration or a malformed input workload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SimulationError {
    ZeroWorkers,
    EmptyTenant,
    DuplicateTenant(String),
    ZeroTenantWeight(String),
    EmptyRequestId,
    DuplicateRequestId(String),
    UnknownTenant { id: String, tenant: String },
    ZeroCost(String),
    ClockOverflow(String),
    Stalled,
}

impl fmt::Display for SimulationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroWorkers => formatter.write_str("simulation requires at least one worker"),
            Self::EmptyTenant => formatter.write_str("tenant identifiers cannot be empty"),
            Self::DuplicateTenant(tenant) => {
                write!(formatter, "tenant {tenant:?} is configured more than once")
            }
            Self::ZeroTenantWeight(tenant) => {
                write!(formatter, "tenant {tenant:?} must have positive weight")
            }
            Self::EmptyRequestId => formatter.write_str("request identifiers cannot be empty"),
            Self::DuplicateRequestId(id) => {
                write!(formatter, "request ID {id:?} is configured more than once")
            }
            Self::UnknownTenant { id, tenant } => {
                write!(
                    formatter,
                    "request {id:?} names unconfigured tenant {tenant:?}"
                )
            }
            Self::ZeroCost(id) => {
                write!(formatter, "request {id:?} must have positive service cost")
            }
            Self::ClockOverflow(id) => write!(
                formatter,
                "service interval for request {id:?} overflows the virtual clock"
            ),
            Self::Stalled => formatter.write_str("pending work has no future simulation event"),
        }
    }
}

impl std::error::Error for SimulationError {}

struct RunningJob {
    arrival_index: usize,
    finish_at: u64,
}

/// Run arrivals, cancellations, and service completions on an integer virtual
/// clock. The same input yields byte-for-byte stable serialized output.
pub fn simulate(input: SimulationInput) -> Result<SimulationReport, SimulationError> {
    if input.workers == 0 {
        return Err(SimulationError::ZeroWorkers);
    }

    let mut arrivals = input.arrivals;
    arrivals.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    let arrival_indices: HashMap<&str, usize> = arrivals
        .iter()
        .enumerate()
        .map(|(index, arrival)| (arrival.id.as_str(), index))
        .collect();

    let mut configured_weights = BTreeMap::new();
    let mut scheduler = Scheduler::new(input.scheduler.clone());
    for tenant in &input.tenants {
        if tenant.tenant.is_empty() {
            return Err(SimulationError::EmptyTenant);
        }
        if tenant.weight == 0 {
            return Err(SimulationError::ZeroTenantWeight(tenant.tenant.clone()));
        }
        if configured_weights
            .insert(tenant.tenant.clone(), tenant.weight)
            .is_some()
        {
            return Err(SimulationError::DuplicateTenant(tenant.tenant.clone()));
        }
        // Duplicate and zero-weight conditions were checked above.
        scheduler
            .register_tenant(tenant.tenant.clone(), tenant.weight)
            .expect("validated tenant registration");
    }

    let mut request_ids = HashSet::with_capacity(arrivals.len());
    for arrival in &arrivals {
        if arrival.id.is_empty() {
            return Err(SimulationError::EmptyRequestId);
        }
        if !request_ids.insert(arrival.id.clone()) {
            return Err(SimulationError::DuplicateRequestId(arrival.id.clone()));
        }
        if arrival.cost == 0 {
            return Err(SimulationError::ZeroCost(arrival.id.clone()));
        }
        if !configured_weights.contains_key(&arrival.tenant) {
            return Err(SimulationError::UnknownTenant {
                id: arrival.id.clone(),
                tenant: arrival.tenant.clone(),
            });
        }
    }

    let mut outcomes: Vec<JobOutcome> = arrivals
        .iter()
        .map(|arrival| JobOutcome {
            id: arrival.id.clone(),
            tenant: arrival.tenant.clone(),
            status: JobOutcomeStatus::Pending,
            arrival_at: arrival.at,
            cancel_requested_at: None,
            cancelled_at: None,
            started_at: None,
            completed_at: None,
            queue_wait: None,
            latency: None,
            lateness: None,
        })
        .collect();
    let mut accepted = vec![false; arrivals.len()];
    let tokens: Vec<CancellationToken> = (0..arrivals.len())
        .map(|_| CancellationToken::new())
        .collect();
    let mut cancellations: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (index, arrival) in arrivals.iter().enumerate() {
        if let Some(at) = arrival.cancel_at {
            cancellations.entry(at).or_default().push(index);
        }
    }

    let mut trace = Vec::new();
    let worker_count = input.workers.min(arrivals.len());
    let mut workers: Vec<Option<RunningJob>> = (0..worker_count).map(|_| None).collect();
    let mut arrival_cursor = 0;
    let mut now = 0;

    loop {
        let next_arrival = arrivals.get(arrival_cursor).map(|arrival| arrival.at);
        let next_cancellation = cancellations.keys().next().copied();
        let next_completion = workers
            .iter()
            .filter_map(Option::as_ref)
            .map(|job| job.finish_at)
            .min();
        let next_time = [next_arrival, next_cancellation, next_completion]
            .into_iter()
            .flatten()
            .min();
        let Some(event_time) = next_time else {
            if scheduler.pending_len() > 0 {
                // A positive-cost request must become dispatchable after DRR
                // adds rounds. Do not return a misleading partial report if a
                // future scheduler change violates that invariant.
                return Err(SimulationError::Stalled);
            }
            break;
        };
        now = now.max(event_time);

        // Cancellation wins ties against dequeue/start. A request already in
        // service is allowed to finish, matching the scheduler's cancellation
        // contract for queued work.
        if let Some(indices) = cancellations.remove(&now) {
            for index in indices {
                if outcomes[index].status == JobOutcomeStatus::Rejected
                    || outcomes[index].status == JobOutcomeStatus::Served
                {
                    continue;
                }
                tokens[index].cancel();
                outcomes[index].cancel_requested_at = arrivals[index].cancel_at;
                trace.push(trace_event(
                    &arrivals[index],
                    now,
                    TraceKind::CancellationRequested,
                    None,
                ));
            }
        }

        // Stable completion order is worker index order.
        for (worker, worker_slot) in workers.iter_mut().enumerate() {
            let is_done = worker_slot.as_ref().is_some_and(|job| job.finish_at == now);
            if !is_done {
                continue;
            }
            let completed = worker_slot.take().expect("completion was present");
            let arrival = &arrivals[completed.arrival_index];
            let outcome = &mut outcomes[completed.arrival_index];
            outcome.status = JobOutcomeStatus::Served;
            outcome.completed_at = Some(now);
            let latency = now.saturating_sub(arrival.at);
            outcome.latency = Some(latency);
            outcome.lateness = Some(
                arrival
                    .deadline
                    .map_or(0, |deadline| now.saturating_sub(deadline)),
            );
            trace.push(trace_event(arrival, now, TraceKind::Complete, Some(worker)));
        }

        // Arrivals at the same time are admitted in lexical request-ID order.
        while arrivals
            .get(arrival_cursor)
            .is_some_and(|arrival| arrival.at == now)
        {
            let index = arrival_cursor;
            let arrival = &arrivals[index];
            let request = Request::new(
                arrival.id.clone(),
                arrival.tenant.clone(),
                arrival.cost,
                arrival.priority,
                arrival.deadline,
                (),
            )
            .with_cancellation(tokens[index].clone());
            if scheduler.enqueue(now, request).is_ok() {
                accepted[index] = true;
                trace.push(trace_event(arrival, now, TraceKind::Arrival, None));
            } else {
                outcomes[index].status = JobOutcomeStatus::Rejected;
                trace.push(trace_event(arrival, now, TraceKind::Rejected, None));
            }
            arrival_cursor += 1;
        }

        // Fill free workers in stable index order. Every dequeue purges all
        // canceled/deadline-missed waiting work, allowing the simulator to
        // attribute scheduler counters back to the corresponding request IDs.
        for (worker, worker_slot) in workers.iter_mut().enumerate() {
            if worker_slot.is_some() {
                continue;
            }
            let Some(dispatch) = scheduler.dequeue(now) else {
                reconcile_dropped(
                    now,
                    &arrivals,
                    &input.scheduler,
                    &accepted,
                    &tokens,
                    &mut outcomes,
                    &mut trace,
                );
                break;
            };
            reconcile_dropped(
                now,
                &arrivals,
                &input.scheduler,
                &accepted,
                &tokens,
                &mut outcomes,
                &mut trace,
            );
            let index = *arrival_indices
                .get(dispatch.request.id.as_str())
                .expect("dispatch ID came from a validated arrival");
            let finish_at = now
                .checked_add(dispatch.request.cost)
                .ok_or_else(|| SimulationError::ClockOverflow(dispatch.request.id.clone()))?;
            outcomes[index].status = JobOutcomeStatus::Running;
            outcomes[index].started_at = Some(dispatch.started_at);
            outcomes[index].queue_wait =
                Some(dispatch.started_at.saturating_sub(dispatch.enqueued_at));
            trace.push(trace_event(
                &arrivals[index],
                now,
                TraceKind::Start,
                Some(worker),
            ));
            *worker_slot = Some(RunningJob {
                arrival_index: index,
                finish_at,
            });
        }
    }

    let diagnostics = scheduler.snapshot(now);
    let mut tenant_reports = Vec::with_capacity(configured_weights.len());
    let mut served_cost = BTreeMap::new();
    for (tenant, weight) in &configured_weights {
        let tenant_outcomes: Vec<_> = outcomes
            .iter()
            .filter(|outcome| &outcome.tenant == tenant)
            .collect();
        let latencies: Vec<u64> = tenant_outcomes
            .iter()
            .filter_map(|outcome| outcome.latency)
            .collect();
        let served = tenant_outcomes
            .iter()
            .filter(|outcome| outcome.status == JobOutcomeStatus::Served)
            .count() as u64;
        let service_cost = tenant_outcomes
            .iter()
            .filter(|outcome| outcome.status == JobOutcomeStatus::Served)
            .filter_map(|outcome| {
                arrival_indices
                    .get(outcome.id.as_str())
                    .map(|index| arrivals[*index].cost)
            })
            .fold(0_u64, u64::saturating_add);
        served_cost.insert(tenant.clone(), service_cost);
        let percentiles = latency_percentiles(&latencies);
        let mean_latency = if latencies.is_empty() {
            None
        } else {
            Some(latencies.iter().map(|value| *value as f64).sum::<f64>() / latencies.len() as f64)
        };
        tenant_reports.push(TenantReport {
            tenant: tenant.clone(),
            weight: *weight,
            submitted: tenant_outcomes.len() as u64,
            admitted: tenant_outcomes
                .iter()
                .filter(|outcome| outcome.status != JobOutcomeStatus::Rejected)
                .count() as u64,
            served,
            cancelled: tenant_outcomes
                .iter()
                .filter(|outcome| outcome.status == JobOutcomeStatus::Cancelled)
                .count() as u64,
            expired: tenant_outcomes
                .iter()
                .filter(|outcome| outcome.status == JobOutcomeStatus::Expired)
                .count() as u64,
            rejected: tenant_outcomes
                .iter()
                .filter(|outcome| outcome.status == JobOutcomeStatus::Rejected)
                .count() as u64,
            service_cost,
            mean_latency,
            latency: LatencySummary {
                p50: percentiles.map(|value| value.p50),
                p95: percentiles.map(|value| value.p95),
                p99: percentiles.map(|value| value.p99),
            },
        });
    }
    let weighted_jain_index = weighted_jain_index(&served_cost, &configured_weights)
        .expect("simulator has one positive weight for every tenant");

    Ok(SimulationReport {
        finished_at: now,
        outcomes,
        tenants: tenant_reports,
        trace,
        diagnostics,
        weighted_jain_index,
    })
}

fn reconcile_dropped(
    now: u64,
    arrivals: &[SimArrival],
    config: &SchedulerConfig,
    accepted: &[bool],
    tokens: &[CancellationToken],
    outcomes: &mut [JobOutcome],
    trace: &mut Vec<TraceEvent>,
) {
    for index in 0..arrivals.len() {
        if !accepted[index] || outcomes[index].status != JobOutcomeStatus::Pending {
            continue;
        }
        let (status, kind) = if tokens[index].is_cancelled() {
            (JobOutcomeStatus::Cancelled, TraceKind::Cancelled)
        } else if config.drop_if_deadline_missed
            && arrivals[index].deadline.is_some_and(|deadline| {
                now.checked_add(arrivals[index].cost)
                    .is_none_or(|finish| finish > deadline)
            })
        {
            (JobOutcomeStatus::Expired, TraceKind::Expired)
        } else {
            continue;
        };
        outcomes[index].status = status;
        outcomes[index].cancelled_at = (kind == TraceKind::Cancelled).then_some(now);
        trace.push(trace_event(&arrivals[index], now, kind, None));
    }
}

fn trace_event(
    arrival: &SimArrival,
    at: u64,
    kind: TraceKind,
    worker: Option<usize>,
) -> TraceEvent {
    TraceEvent {
        at,
        kind,
        id: arrival.id.clone(),
        tenant: arrival.tenant.clone(),
        worker,
    }
}

#[cfg(test)]
mod tests {
    use super::{simulate, JobOutcomeStatus, SimArrival, SimulationInput, TenantWeight, TraceKind};
    use crate::SchedulerConfig;

    #[test]
    fn cancellation_at_arrival_and_missed_deadlines_never_start() {
        let input = SimulationInput {
            workers: 1,
            scheduler: SchedulerConfig::default(),
            tenants: vec![
                TenantWeight {
                    tenant: "alpha".into(),
                    weight: 1,
                },
                TenantWeight {
                    tenant: "beta".into(),
                    weight: 1,
                },
            ],
            arrivals: vec![
                SimArrival {
                    at: 0,
                    id: "cancelled".into(),
                    tenant: "alpha".into(),
                    cost: 1,
                    priority: 0,
                    deadline: None,
                    cancel_at: Some(0),
                },
                SimArrival {
                    at: 0,
                    id: "expired".into(),
                    tenant: "beta".into(),
                    cost: 5,
                    priority: 0,
                    deadline: Some(4),
                    cancel_at: None,
                },
                SimArrival {
                    at: 0,
                    id: "served".into(),
                    tenant: "beta".into(),
                    cost: 2,
                    priority: 0,
                    deadline: None,
                    cancel_at: None,
                },
            ],
        };

        let first = simulate(input.clone()).unwrap();
        let second = simulate(input).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.outcomes[0].status, JobOutcomeStatus::Cancelled);
        assert_eq!(first.outcomes[1].status, JobOutcomeStatus::Expired);
        assert_eq!(first.outcomes[2].status, JobOutcomeStatus::Served);
        assert_eq!(first.diagnostics.cancelled, 1);
        assert_eq!(first.diagnostics.expired, 1);
        assert_eq!(first.diagnostics.served, 1);
        assert!(first
            .trace
            .iter()
            .any(|event| { event.id == "cancelled" && event.kind == TraceKind::Cancelled }));
        assert!(!first
            .trace
            .iter()
            .any(|event| { event.id == "cancelled" && event.kind == TraceKind::Start }));
    }

    #[test]
    fn idle_worker_drains_later_arrival_after_parallel_completions() {
        let report = simulate(SimulationInput {
            workers: 2,
            scheduler: SchedulerConfig::default(),
            tenants: vec![TenantWeight {
                tenant: "t".into(),
                weight: 1,
            }],
            arrivals: vec![
                SimArrival {
                    at: 0,
                    id: "first".into(),
                    tenant: "t".into(),
                    cost: 2,
                    priority: 0,
                    deadline: None,
                    cancel_at: None,
                },
                SimArrival {
                    at: 0,
                    id: "second".into(),
                    tenant: "t".into(),
                    cost: 2,
                    priority: 0,
                    deadline: None,
                    cancel_at: None,
                },
                SimArrival {
                    at: 1,
                    id: "later".into(),
                    tenant: "t".into(),
                    cost: 1,
                    priority: 0,
                    deadline: None,
                    cancel_at: None,
                },
            ],
        })
        .unwrap();

        let later = report
            .outcomes
            .iter()
            .find(|outcome| outcome.id == "later")
            .unwrap();
        assert_eq!(later.started_at, Some(2));
        assert_eq!(later.completed_at, Some(3));
        assert_eq!(report.diagnostics.served, 3);
    }

    #[test]
    fn serve_late_policy_reports_deadline_lateness_and_latency_percentiles() {
        let report = simulate(SimulationInput {
            workers: 1,
            scheduler: SchedulerConfig {
                drop_if_deadline_missed: false,
                ..SchedulerConfig::default()
            },
            tenants: vec![TenantWeight {
                tenant: "deadline".into(),
                weight: 1,
            }],
            arrivals: vec![
                SimArrival {
                    at: 0,
                    id: "on-time".into(),
                    tenant: "deadline".into(),
                    cost: 2,
                    priority: 0,
                    deadline: Some(2),
                    cancel_at: None,
                },
                SimArrival {
                    at: 0,
                    id: "late".into(),
                    tenant: "deadline".into(),
                    cost: 3,
                    priority: 0,
                    deadline: Some(4),
                    cancel_at: None,
                },
            ],
        })
        .unwrap();

        let late = report
            .outcomes
            .iter()
            .find(|outcome| outcome.id == "late")
            .unwrap();
        assert_eq!(late.completed_at, Some(5));
        assert_eq!(late.lateness, Some(1));
        assert_eq!(report.diagnostics.late_served, 1);
        assert_eq!(report.tenants[0].latency.p50, Some(2));
        assert_eq!(report.tenants[0].latency.p95, Some(5));
    }
}
