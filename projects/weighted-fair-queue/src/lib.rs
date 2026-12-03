//! A deterministic, in-memory scheduler combining weighted fair queuing and
//! deficit round robin. Time and service costs use caller-defined integer
//! units, so the same input produces the same dispatch sequence.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub mod fairness;
pub mod simulator;

/// Queue admission and scheduling settings. Capacity limits count queued
/// requests and do not include requests already dispatched to workers.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct SchedulerConfig {
    /// Deficit added per active scheduling round, multiplied by tenant weight.
    /// A value of zero is normalized to one by `Scheduler::new` so every
    /// positive-cost request can eventually become eligible.
    pub quantum: u64,
    /// Maximum number of requests waiting across all tenants.
    pub max_pending: usize,
    /// Maximum number of requests waiting for one tenant.
    pub max_pending_per_tenant: usize,
    /// If true, remove requests whose estimated service completion is past
    /// their deadline. If false, dispatch them and record lateness.
    pub drop_if_deadline_missed: bool,
    /// Number of clock units after which a request gains one priority point.
    /// Set to zero to disable aging.
    pub aging_interval: u64,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            quantum: 8,
            max_pending: 1_024,
            max_pending_per_tenant: 256,
            drop_if_deadline_missed: true,
            aging_interval: 100,
        }
    }
}

/// A cancellation handle can be cloned by the caller and cancelled from any
/// thread. Cancellation takes effect when the scheduler next advances.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Work admitted to the scheduler. `cost` is the predicted service duration
/// and the DRR accounting size; it must be positive.
#[derive(Debug)]
pub struct Request<T> {
    pub id: String,
    pub tenant: String,
    pub cost: u64,
    pub priority: i32,
    pub deadline: Option<u64>,
    pub payload: T,
    pub cancellation: CancellationToken,
}

impl<T> Request<T> {
    pub fn new(
        id: impl Into<String>,
        tenant: impl Into<String>,
        cost: u64,
        priority: i32,
        deadline: Option<u64>,
        payload: T,
    ) -> Self {
        Self {
            id: id.into(),
            tenant: tenant.into(),
            cost,
            priority,
            deadline,
            payload,
            cancellation: CancellationToken::new(),
        }
    }

    pub fn with_cancellation(mut self, cancellation: CancellationToken) -> Self {
        self.cancellation = cancellation;
        self
    }
}

/// Returned when work is selected for service. The virtual finish tag is
/// assigned in actual dispatch order, including priority reordering.
#[derive(Debug)]
pub struct Dispatch<T> {
    pub request: Request<T>,
    pub enqueued_at: u64,
    pub started_at: u64,
    /// Tenant virtual finish after accounting for this request's cost.
    pub virtual_finish: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnqueueError {
    UnknownTenant,
    QueueFull,
    TenantQueueFull,
    DuplicateId,
    ZeroCost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TenantRegistrationError {
    ZeroWeight,
    AlreadyRegistered,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct TenantDiagnostics {
    pub admitted: u64,
    pub served: u64,
    pub rejected: u64,
    /// Total work discarded before service, including rejected, cancelled,
    /// and expired requests.
    pub dropped: u64,
    pub expired: u64,
    pub cancelled: u64,
    pub late_served: u64,
    pub service_cost: u64,
    pub total_queue_wait: u64,
    pub max_queue_wait: u64,
    pub max_lateness: u64,
    /// Updated in snapshots to expose the oldest request currently waiting.
    pub oldest_wait: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct QueueDiagnostics {
    pub admitted: u64,
    pub served: u64,
    pub rejected: u64,
    /// Total work discarded before service, including rejected, cancelled,
    /// and expired requests.
    pub dropped: u64,
    pub expired: u64,
    pub cancelled: u64,
    pub late_served: u64,
    pub pending: usize,
    pub max_queue_wait: u64,
    pub max_lateness: u64,
    pub tenants: BTreeMap<String, TenantDiagnostics>,
}

struct Queued<T> {
    request: Request<T>,
    enqueued_at: u64,
    sequence: u128,
}

struct TenantQueue<T> {
    weight: u32,
    deficit: u64,
    last_virtual_finish: f64,
    pending: Vec<Queued<T>>,
}

/// In-memory scheduler. Tenant identifiers and tie breaks use lexical order,
/// making dispatch stable across runs.
pub struct Scheduler<T> {
    config: SchedulerConfig,
    tenants: BTreeMap<String, TenantQueue<T>>,
    active_ids: HashSet<String>,
    diagnostics: QueueDiagnostics,
    pending: usize,
    sequence: u128,
    global_virtual_time: f64,
    last_now: u64,
}

impl<T> Scheduler<T> {
    pub fn new(mut config: SchedulerConfig) -> Self {
        config.quantum = config.quantum.max(1);
        Self {
            config,
            tenants: BTreeMap::new(),
            active_ids: HashSet::new(),
            diagnostics: QueueDiagnostics::default(),
            pending: 0,
            sequence: 0,
            global_virtual_time: 0.0,
            last_now: 0,
        }
    }

    pub fn register_tenant(
        &mut self,
        tenant: impl Into<String>,
        weight: u32,
    ) -> Result<(), TenantRegistrationError> {
        if weight == 0 {
            return Err(TenantRegistrationError::ZeroWeight);
        }
        let tenant = tenant.into();
        if self.tenants.contains_key(&tenant) {
            return Err(TenantRegistrationError::AlreadyRegistered);
        }
        self.tenants.insert(
            tenant.clone(),
            TenantQueue {
                weight,
                deficit: 0,
                last_virtual_finish: self.global_virtual_time,
                pending: Vec::new(),
            },
        );
        self.diagnostics
            .tenants
            .insert(tenant, TenantDiagnostics::default());
        Ok(())
    }

    /// Admit a request or reject the newest request when a configured bound is
    /// reached. Rejections are counted in the diagnostics.
    pub fn enqueue(&mut self, now: u64, request: Request<T>) -> Result<(), EnqueueError> {
        let now = self.advance_clock(now);
        self.discard_cancelled_and_expired(now);
        let tenant = request.tenant.clone();
        let error = if request.cost == 0 {
            Some(EnqueueError::ZeroCost)
        } else if !self.tenants.contains_key(&tenant) {
            Some(EnqueueError::UnknownTenant)
        } else if self.active_ids.contains(&request.id) {
            Some(EnqueueError::DuplicateId)
        } else if self.pending >= self.config.max_pending {
            Some(EnqueueError::QueueFull)
        } else if self
            .tenants
            .get(&tenant)
            .is_some_and(|q| q.pending.len() >= self.config.max_pending_per_tenant)
        {
            Some(EnqueueError::TenantQueueFull)
        } else {
            None
        };
        if let Some(error) = error {
            self.diagnostics.rejected += 1;
            self.diagnostics.dropped += 1;
            if let Some(stats) = self.diagnostics.tenants.get_mut(&tenant) {
                stats.rejected += 1;
                stats.dropped += 1;
            }
            return Err(error);
        }

        let queue = self
            .tenants
            .get_mut(&tenant)
            .expect("registered tenant checked above");
        queue.pending.push(Queued {
            request,
            enqueued_at: now,
            sequence: self.sequence,
        });
        self.sequence = self.sequence.wrapping_add(1);
        self.active_ids.insert(
            queue
                .pending
                .last()
                .expect("just pushed")
                .request
                .id
                .clone(),
        );
        self.pending += 1;
        self.diagnostics.pending = self.pending;
        self.diagnostics.admitted += 1;
        self.diagnostics
            .tenants
            .get_mut(&tenant)
            .expect("registered tenant diagnostics")
            .admitted += 1;
        Ok(())
    }

    /// Cancel a queued request by identifier. The request is discarded and
    /// accounted the next time `enqueue` or `dequeue` advances the queue.
    pub fn cancel(&self, id: &str) -> bool {
        for queue in self.tenants.values() {
            if let Some(item) = queue.pending.iter().find(|item| item.request.id == id) {
                item.request.cancellation.cancel();
                return true;
            }
        }
        false
    }

    /// Return the next request eligible for service at `now`, expiring and
    /// removing cancelled work first.
    pub fn dequeue(&mut self, now: u64) -> Option<Dispatch<T>> {
        let now = self.advance_clock(now);
        self.discard_cancelled_and_expired(now);
        if self.pending == 0 {
            return None;
        }

        loop {
            let eligible = self.best_eligible_tenant(now);
            if let Some(tenant) = eligible {
                let global_virtual_time = self.global_virtual_time;
                let queue = self
                    .tenants
                    .get_mut(&tenant)
                    .expect("eligible tenant exists");
                let index = Self::best_item_index(queue, now, self.config.aging_interval)
                    .expect("nonempty tenant has a best item");
                let request_cost = queue.pending[index].request.cost;
                let virtual_finish =
                    Self::next_virtual_finish(queue, request_cost, global_virtual_time);
                let item = queue.pending.remove(index);
                queue.deficit = queue.deficit.saturating_sub(item.request.cost);
                if queue.pending.is_empty() {
                    queue.deficit = 0;
                }
                queue.last_virtual_finish = virtual_finish;
                self.pending -= 1;
                self.active_ids.remove(&item.request.id);
                self.global_virtual_time = self.global_virtual_time.max(virtual_finish);
                let wait = now.saturating_sub(item.enqueued_at);
                let lateness = item.deadline_lateness(now);
                self.diagnostics.served += 1;
                self.diagnostics.pending = self.pending;
                self.diagnostics.max_queue_wait = self.diagnostics.max_queue_wait.max(wait);
                if lateness > 0 {
                    self.diagnostics.late_served += 1;
                    self.diagnostics.max_lateness = self.diagnostics.max_lateness.max(lateness);
                }
                let stats = self
                    .diagnostics
                    .tenants
                    .get_mut(&tenant)
                    .expect("tenant stats registered");
                stats.served += 1;
                stats.service_cost = stats.service_cost.saturating_add(item.request.cost);
                stats.total_queue_wait = stats.total_queue_wait.saturating_add(wait);
                stats.max_queue_wait = stats.max_queue_wait.max(wait);
                if lateness > 0 {
                    stats.late_served += 1;
                    stats.max_lateness = stats.max_lateness.max(lateness);
                }
                return Some(Dispatch {
                    request: item.request,
                    enqueued_at: item.enqueued_at,
                    started_at: now,
                    virtual_finish,
                });
            }
            self.add_drr_rounds();
        }
    }

    pub fn pending_len(&self) -> usize {
        self.pending
    }

    pub fn diagnostics(&self) -> &QueueDiagnostics {
        &self.diagnostics
    }

    /// Return a diagnostics snapshot including the current oldest wait for
    /// every tenant. Cancelled and expired work is removed when `enqueue` or
    /// `dequeue` advances the scheduler.
    pub fn snapshot(&self, now: u64) -> QueueDiagnostics {
        let now = now.max(self.last_now);
        let mut snapshot = self.diagnostics.clone();
        snapshot.pending = self.pending;
        for (name, queue) in &self.tenants {
            let oldest_wait = queue
                .pending
                .iter()
                .map(|item| now.saturating_sub(item.enqueued_at))
                .max()
                .unwrap_or(0);
            snapshot
                .tenants
                .entry(name.clone())
                .or_default()
                .oldest_wait = oldest_wait;
            snapshot.max_queue_wait = snapshot.max_queue_wait.max(oldest_wait);
        }
        snapshot
    }

    fn advance_clock(&mut self, now: u64) -> u64 {
        self.last_now = self.last_now.max(now);
        self.last_now
    }

    fn discard_cancelled_and_expired(&mut self, now: u64) {
        let drop_deadline = self.config.drop_if_deadline_missed;
        for (tenant, queue) in &mut self.tenants {
            let mut kept = Vec::with_capacity(queue.pending.len());
            for item in queue.pending.drain(..) {
                let cancelled = item.request.cancellation.is_cancelled();
                let expired = drop_deadline
                    && item.request.deadline.is_some_and(|deadline| {
                        now.checked_add(item.request.cost)
                            .is_none_or(|finish| finish > deadline)
                    });
                if cancelled || expired {
                    self.pending -= 1;
                    self.active_ids.remove(&item.request.id);
                    if cancelled {
                        self.diagnostics.cancelled += 1;
                        self.diagnostics.dropped += 1;
                        let stats = self
                            .diagnostics
                            .tenants
                            .get_mut(tenant)
                            .expect("tenant stats registered");
                        stats.cancelled += 1;
                        stats.dropped += 1;
                    } else {
                        self.diagnostics.expired += 1;
                        self.diagnostics.dropped += 1;
                        let stats = self
                            .diagnostics
                            .tenants
                            .get_mut(tenant)
                            .expect("tenant stats registered");
                        stats.expired += 1;
                        stats.dropped += 1;
                    }
                } else {
                    kept.push(item);
                }
            }
            queue.pending = kept;
            if queue.pending.is_empty() {
                queue.deficit = 0;
            }
        }
        self.diagnostics.pending = self.pending;
    }

    fn best_eligible_tenant(&self, now: u64) -> Option<String> {
        self.tenants
            .iter()
            .filter_map(|(tenant, queue)| {
                let index = Self::best_item_index(queue, now, self.config.aging_interval)?;
                let item = &queue.pending[index];
                (item.request.cost <= queue.deficit).then_some((
                    Self::next_virtual_finish(queue, item.request.cost, self.global_virtual_time),
                    tenant,
                ))
            })
            .min_by(|(finish_a, tenant_a), (finish_b, tenant_b)| {
                finish_a
                    .total_cmp(finish_b)
                    .then_with(|| tenant_a.cmp(tenant_b))
            })
            .map(|(_, tenant)| tenant.clone())
    }

    fn best_item_index(queue: &TenantQueue<T>, now: u64, aging_interval: u64) -> Option<usize> {
        queue
            .pending
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let pa = Self::effective_priority(a, now, aging_interval);
                let pb = Self::effective_priority(b, now, aging_interval);
                pb.cmp(&pa)
                    .then_with(|| {
                        a.request
                            .deadline
                            .unwrap_or(u64::MAX)
                            .cmp(&b.request.deadline.unwrap_or(u64::MAX))
                    })
                    .then_with(|| a.sequence.cmp(&b.sequence))
            })
            .map(|(index, _)| index)
    }

    fn effective_priority(item: &Queued<T>, now: u64, aging_interval: u64) -> i64 {
        let age_boost = now
            .saturating_sub(item.enqueued_at)
            .checked_div(aging_interval)
            .unwrap_or(0)
            .min(i64::MAX as u64) as i64;
        i64::from(item.request.priority).saturating_add(age_boost)
    }

    fn next_virtual_finish(queue: &TenantQueue<T>, cost: u64, global_virtual_time: f64) -> f64 {
        queue.last_virtual_finish.max(global_virtual_time) + cost as f64 / f64::from(queue.weight)
    }

    fn add_drr_rounds(&mut self) {
        let min_rounds = self
            .tenants
            .values()
            .filter_map(|queue| {
                let index =
                    Self::best_item_index(queue, self.last_now, self.config.aging_interval)?;
                let cost = queue.pending[index].request.cost;
                let deficit = queue.deficit;
                if cost <= deficit {
                    return Some(0);
                }
                let per_round = self
                    .config
                    .quantum
                    .saturating_mul(u64::from(queue.weight))
                    .max(1);
                let missing = cost - deficit;
                Some(missing.saturating_add(per_round - 1) / per_round)
            })
            .filter(|rounds| *rounds > 0)
            .min()
            .unwrap_or(1);
        for queue in self
            .tenants
            .values_mut()
            .filter(|queue| !queue.pending.is_empty())
        {
            let increment = self
                .config
                .quantum
                .saturating_mul(u64::from(queue.weight))
                .saturating_mul(min_rounds);
            queue.deficit = queue.deficit.saturating_add(increment);
        }
    }
}

impl<T> Queued<T> {
    fn deadline_lateness(&self, started_at: u64) -> u64 {
        self.request.deadline.map_or(0, |deadline| {
            started_at
                .checked_add(self.request.cost)
                .map_or(u64::MAX, |finish| finish.saturating_sub(deadline))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str, tenant: &str, cost: u64, deadline: Option<u64>) -> Request<()> {
        Request::new(id, tenant, cost, 0, deadline, ())
    }

    #[test]
    fn weighted_service_and_tenant_bounds_are_enforced() {
        let mut scheduler = Scheduler::new(SchedulerConfig {
            quantum: 1,
            max_pending: 8,
            max_pending_per_tenant: 2,
            ..SchedulerConfig::default()
        });
        scheduler.register_tenant("heavy", 2).unwrap();
        scheduler.register_tenant("light", 1).unwrap();
        for index in 0..2 {
            scheduler
                .enqueue(0, request(&format!("h{index}"), "heavy", 1, None))
                .unwrap();
            scheduler
                .enqueue(0, request(&format!("l{index}"), "light", 1, None))
                .unwrap();
        }
        assert_eq!(
            scheduler.enqueue(0, request("l2", "light", 1, None)),
            Err(EnqueueError::TenantQueueFull)
        );
        let order: Vec<_> = (0..4)
            .map(|_| scheduler.dequeue(0).unwrap().request.tenant)
            .collect();
        assert_eq!(order, ["heavy", "heavy", "light", "light"]);
        assert_eq!(scheduler.diagnostics().rejected, 1);
    }

    #[test]
    fn cancellation_and_deadline_drops_are_never_dispatched() {
        let mut scheduler = Scheduler::new(SchedulerConfig::default());
        scheduler.register_tenant("t", 1).unwrap();
        let token = CancellationToken::new();
        scheduler
            .enqueue(
                0,
                request("cancel", "t", 1, None).with_cancellation(token.clone()),
            )
            .unwrap();
        scheduler
            .enqueue(0, request("late", "t", 5, Some(4)))
            .unwrap();
        token.cancel();
        assert!(scheduler.dequeue(0).is_none());
        assert_eq!(scheduler.diagnostics().cancelled, 1);
        assert_eq!(scheduler.diagnostics().expired, 1);
        assert_eq!(scheduler.diagnostics().served, 0);
    }

    #[test]
    fn deadlines_and_priority_order_requests_within_a_tenant() {
        let mut scheduler = Scheduler::new(SchedulerConfig {
            quantum: 4,
            drop_if_deadline_missed: false,
            ..SchedulerConfig::default()
        });
        scheduler.register_tenant("t", 1).unwrap();
        scheduler
            .enqueue(0, Request::new("normal", "t", 1, 0, Some(20), ()))
            .unwrap();
        scheduler
            .enqueue(0, Request::new("urgent", "t", 1, 2, Some(30), ()))
            .unwrap();
        let dispatch = scheduler.dequeue(0).unwrap();
        assert_eq!(dispatch.request.id, "urgent");
        assert_eq!(scheduler.dequeue(0).unwrap().request.id, "normal");
    }

    #[test]
    fn cancelled_reservations_do_not_charge_future_virtual_service() {
        let mut scheduler = Scheduler::new(SchedulerConfig::default());
        scheduler.register_tenant("a", 1).unwrap();
        scheduler.register_tenant("b", 1).unwrap();
        let token = CancellationToken::new();
        scheduler
            .enqueue(
                0,
                request("cancelled", "a", 100, None).with_cancellation(token.clone()),
            )
            .unwrap();
        scheduler.enqueue(0, request("b0", "b", 1, None)).unwrap();
        token.cancel();

        assert_eq!(scheduler.dequeue(0).unwrap().request.id, "b0");
        scheduler.enqueue(1, request("a1", "a", 1, None)).unwrap();
        scheduler.enqueue(1, request("b1", "b", 1, None)).unwrap();
        assert_eq!(scheduler.dequeue(1).unwrap().request.id, "a1");
    }

    #[test]
    fn deadline_overflow_is_expired_instead_of_misclassified_as_on_time() {
        let mut scheduler = Scheduler::new(SchedulerConfig::default());
        scheduler.register_tenant("t", 1).unwrap();
        scheduler
            .enqueue(u64::MAX - 1, request("overflow", "t", 2, Some(u64::MAX)))
            .unwrap();

        assert!(scheduler.dequeue(u64::MAX - 1).is_none());
        assert_eq!(scheduler.diagnostics().expired, 1);
        assert_eq!(scheduler.diagnostics().dropped, 1);
    }
}
