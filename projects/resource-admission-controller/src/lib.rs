use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResourceVector {
    pub accelerator_mb: u64,
    pub cpu_millis: u64,
    pub host_memory_mb: u64,
}

impl ResourceVector {
    fn fits_within(self, capacity: Self) -> bool {
        self.accelerator_mb <= capacity.accelerator_mb
            && self.cpu_millis <= capacity.cpu_millis
            && self.host_memory_mb <= capacity.host_memory_mb
    }

    fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            accelerator_mb: self.accelerator_mb.checked_add(other.accelerator_mb)?,
            cpu_millis: self.cpu_millis.checked_add(other.cpu_millis)?,
            host_memory_mb: self.host_memory_mb.checked_add(other.host_memory_mb)?,
        })
    }

    fn checked_sub(self, other: Self) -> Option<Self> {
        Some(Self {
            accelerator_mb: self.accelerator_mb.checked_sub(other.accelerator_mb)?,
            cpu_millis: self.cpu_millis.checked_sub(other.cpu_millis)?,
            host_memory_mb: self.host_memory_mb.checked_sub(other.host_memory_mb)?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueueOrder {
    Fifo,
    #[default]
    PriorityFifo,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PreemptionVictimPolicy {
    #[default]
    LowestPriorityFirst,
    OldestFirst,
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq)]
pub struct UtilizationFraction {
    pub accelerator: f64,
    pub cpu: f64,
    pub host_memory: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub id: String,
    pub tenant: String,
    pub resources: ResourceVector,
    pub priority: i32,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    pub duration_ms: u64,
}

impl Workload {
    pub fn validate(&self, capacity: ResourceVector, tenant_limit: usize) -> Result<(), String> {
        if self.id.trim().is_empty() || self.tenant.trim().is_empty() {
            return Err("id and tenant must be non-empty".into());
        }
        if self.duration_ms == 0 {
            return Err("duration_ms must be positive".into());
        }
        if !self.resources.fits_within(capacity) {
            return Err("resource request exceeds total capacity".into());
        }
        if tenant_limit == 0 {
            return Err("tenant limit must be positive".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Policy {
    Queue { max_wait_ms: u64 },
    Preempt { max_wait_ms: u64 },
}

impl Default for Policy {
    fn default() -> Self {
        Self::Queue {
            max_wait_ms: u64::MAX,
        }
    }
}

impl Policy {
    fn max_wait_ms(&self) -> u64 {
        match self {
            Self::Queue { max_wait_ms } | Self::Preempt { max_wait_ms } => *max_wait_ms,
        }
    }

    fn permits_preemption(&self) -> bool {
        matches!(self, Self::Preempt { .. })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub capacity: ResourceVector,
    pub tenant_limits: BTreeMap<String, usize>,
    #[serde(default)]
    pub policy: Policy,
    #[serde(default)]
    pub queue_order: QueueOrder,
    #[serde(default)]
    pub preemption_victim_policy: PreemptionVictimPolicy,
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .tenant_limits
            .iter()
            .any(|(tenant, limit)| tenant.trim().is_empty() || *limit == 0)
        {
            return Err("tenant names and tenant limits must be non-empty and positive".into());
        }
        Ok(())
    }

    fn tenant_limit(&self, tenant: &str) -> usize {
        self.tenant_limits
            .get(tenant)
            .copied()
            .unwrap_or(usize::MAX)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Record {
    Admit { at_ms: u64, workload: Workload },
    Release { at_ms: u64, id: String },
    Advance { at_ms: u64 },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    Admitted {
        id: String,
    },
    Queued {
        id: String,
        reason: String,
    },
    Rejected {
        id: String,
        reason: String,
    },
    Released {
        id: String,
    },
    UnknownRelease {
        id: String,
    },
    /// Queue wait exceeded the configured maximum.
    Expired {
        id: String,
    },
    /// The absolute workload deadline passed while the workload was queued.
    DeadlineExpired {
        id: String,
    },
    DurationExpired {
        id: String,
    },
    Preempted {
        id: String,
        by: String,
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct TraceEvent {
    pub at_ms: u64,
    pub result: Decision,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct TenantMetrics {
    pub admitted: u64,
    pub rejected: u64,
    pub wait_ms: u128,
    pub mean_wait_ms: f64,
    pub admission_share: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub events: Vec<TraceEvent>,
    pub utilization: ResourceVector,
    pub utilization_fraction: UtilizationFraction,
    pub capacity: ResourceVector,
    pub tenant_metrics: BTreeMap<String, TenantMetrics>,
    pub average_wait_ms: f64,
    pub jain_fairness: f64,
}

#[derive(Clone, Debug)]
struct Reservation {
    workload: Workload,
    expires_at_ms: u64,
    admitted_order: u64,
}

#[derive(Clone, Debug)]
struct Pending {
    workload: Workload,
    enqueued_at_ms: u64,
    sequence: u64,
}

pub struct Engine {
    config: Config,
    now_ms: u64,
    used: ResourceVector,
    active: BTreeMap<String, Reservation>,
    pending: Vec<Pending>,
    seen_ids: HashSet<String>,
    next_sequence: u64,
    events: Vec<TraceEvent>,
    tenant_metrics: BTreeMap<String, TenantMetrics>,
    total_wait_ms: u128,
    admitted_total: u64,
    next_admitted_order: u64,
}

impl Engine {
    pub fn new(config: Config) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            now_ms: 0,
            used: ResourceVector::default(),
            active: BTreeMap::new(),
            pending: Vec::new(),
            seen_ids: HashSet::new(),
            next_sequence: 0,
            events: Vec::new(),
            tenant_metrics: BTreeMap::new(),
            total_wait_ms: 0,
            admitted_total: 0,
            next_admitted_order: 0,
        })
    }

    fn emit(&mut self, at_ms: u64, result: Decision) {
        self.events.push(TraceEvent { at_ms, result });
    }

    fn tenant_active_count(&self, tenant: &str) -> usize {
        self.active
            .values()
            .filter(|reservation| reservation.workload.tenant == tenant)
            .count()
    }

    fn can_reserve(&self, workload: &Workload, used: ResourceVector, tenant_active: usize) -> bool {
        tenant_active < self.config.tenant_limit(&workload.tenant)
            && used
                .checked_add(workload.resources)
                .is_some_and(|total| total.fits_within(self.config.capacity))
    }

    fn admit(&mut self, workload: Workload, waited_ms: u64, at_ms: u64) {
        let next_used = self
            .used
            .checked_add(workload.resources)
            .expect("validated reservation must fit configured capacity");
        let expires_at_ms = at_ms
            .checked_add(workload.duration_ms)
            .expect("duration end time is validated before admission");
        self.used = next_used;
        self.next_admitted_order = self.next_admitted_order.saturating_add(1);
        self.active.insert(
            workload.id.clone(),
            Reservation {
                workload: workload.clone(),
                expires_at_ms,
                admitted_order: self.next_admitted_order,
            },
        );
        let metrics = self
            .tenant_metrics
            .entry(workload.tenant.clone())
            .or_default();
        metrics.admitted = metrics.admitted.saturating_add(1);
        metrics.wait_ms = metrics.wait_ms.saturating_add(u128::from(waited_ms));
        self.total_wait_ms = self.total_wait_ms.saturating_add(u128::from(waited_ms));
        self.admitted_total = self.admitted_total.saturating_add(1);
        self.emit(at_ms, Decision::Admitted { id: workload.id });
    }

    fn release_active(&mut self, id: &str) -> bool {
        let Some(reservation) = self.active.remove(id) else {
            return false;
        };
        self.used = self
            .used
            .checked_sub(reservation.workload.resources)
            .expect("active reservations are included in used resources");
        true
    }

    fn expire_active(&mut self, at_ms: u64) {
        let mut expired: Vec<(u64, String)> = self
            .active
            .iter()
            .filter(|(_, reservation)| reservation.expires_at_ms <= at_ms)
            .map(|(id, reservation)| (reservation.expires_at_ms, id.clone()))
            .collect();
        expired.sort();

        for (_, id) in expired {
            self.release_active(&id);
            self.emit(at_ms, Decision::DurationExpired { id });
        }
    }

    fn expire_pending(&mut self, at_ms: u64) {
        let max_wait_ms = self.config.policy.max_wait_ms();
        let mut expired = Vec::new();
        let mut still_waiting = Vec::with_capacity(self.pending.len());

        for pending in self.pending.drain(..) {
            let wait_expired = at_ms.saturating_sub(pending.enqueued_at_ms) > max_wait_ms;
            let deadline_expired = pending
                .workload
                .deadline_ms
                .is_some_and(|deadline| at_ms > deadline);
            if wait_expired || deadline_expired {
                expired.push((pending, deadline_expired));
            } else {
                still_waiting.push(pending);
            }
        }

        expired.sort_by_key(|(pending, _)| (pending.enqueued_at_ms, pending.sequence));
        self.pending = still_waiting;
        for (pending, deadline_expired) in expired {
            let metrics = self
                .tenant_metrics
                .entry(pending.workload.tenant)
                .or_default();
            metrics.rejected = metrics.rejected.saturating_add(1);
            let decision = if deadline_expired {
                Decision::DeadlineExpired {
                    id: pending.workload.id,
                }
            } else {
                Decision::Expired {
                    id: pending.workload.id,
                }
            };
            self.emit(at_ms, decision);
        }
    }

    fn queue_order(left: &Pending, right: &Pending) -> std::cmp::Ordering {
        right
            .workload
            .priority
            .cmp(&left.workload.priority)
            .then_with(|| left.enqueued_at_ms.cmp(&right.enqueued_at_ms))
            .then_with(|| left.sequence.cmp(&right.sequence))
    }

    fn drain(&mut self, at_ms: u64) {
        self.expire_pending(at_ms);

        loop {
            let queue_order = self.config.queue_order;
            self.pending.sort_by(|left, right| match queue_order {
                QueueOrder::Fifo => left
                    .enqueued_at_ms
                    .cmp(&right.enqueued_at_ms)
                    .then_with(|| left.sequence.cmp(&right.sequence)),
                QueueOrder::PriorityFifo => Self::queue_order(left, right),
            });
            let Some(pending) = self.pending.first() else {
                break;
            };
            let workload = pending.workload.clone();
            let enqueued_at_ms = pending.enqueued_at_ms;
            let tenant_active = self.tenant_active_count(&workload.tenant);
            if !self.can_reserve(&workload, self.used, tenant_active) {
                if self.config.policy.permits_preemption() {
                    let waited_ms = at_ms.saturating_sub(enqueued_at_ms);
                    if self.try_preempt_and_admit(workload, waited_ms, at_ms) {
                        self.pending.remove(0);
                        continue;
                    }
                }
                break;
            }
            let pending = self.pending.remove(0);
            let waited_ms = at_ms.saturating_sub(pending.enqueued_at_ms);
            self.admit(pending.workload, waited_ms, at_ms);
        }
    }

    fn try_preempt_and_admit(&mut self, workload: Workload, waited_ms: u64, at_ms: u64) -> bool {
        let mut victims: Vec<(i32, u64, String, ResourceVector, String)> = self
            .active
            .iter()
            .filter(|(_, reservation)| reservation.workload.priority < workload.priority)
            .map(|(id, reservation)| {
                (
                    reservation.workload.priority,
                    reservation.admitted_order,
                    id.clone(),
                    reservation.workload.resources,
                    reservation.workload.tenant.clone(),
                )
            })
            .collect();
        match self.config.preemption_victim_policy {
            PreemptionVictimPolicy::LowestPriorityFirst => victims.sort_by(|left, right| {
                left.0
                    .cmp(&right.0)
                    .then_with(|| left.1.cmp(&right.1))
                    .then_with(|| left.2.cmp(&right.2))
            }),
            PreemptionVictimPolicy::OldestFirst => victims.sort_by(|left, right| {
                left.1
                    .cmp(&right.1)
                    .then_with(|| left.0.cmp(&right.0))
                    .then_with(|| left.2.cmp(&right.2))
            }),
        }

        let mut projected_used = self.used;
        let mut projected_tenant_active = self.tenant_active_count(&workload.tenant);
        let mut selected = Vec::new();

        for (_, _, id, resources, tenant) in victims {
            projected_used = projected_used
                .checked_sub(resources)
                .expect("candidate reservations are included in used resources");
            if tenant == workload.tenant {
                projected_tenant_active = projected_tenant_active.saturating_sub(1);
            }
            selected.push(id);
            if self.can_reserve(&workload, projected_used, projected_tenant_active) {
                for victim_id in selected {
                    self.release_active(&victim_id);
                    self.emit(
                        at_ms,
                        Decision::Preempted {
                            id: victim_id,
                            by: workload.id.clone(),
                            reason: "higher_priority_workload".into(),
                        },
                    );
                }
                self.admit(workload, waited_ms, at_ms);
                return true;
            }
        }
        false
    }

    fn reject_or_queue(&mut self, workload: Workload, at_ms: u64, reason: &str) {
        let id = workload.id.clone();
        if self.config.policy.max_wait_ms() == 0 {
            let metrics = self.tenant_metrics.entry(workload.tenant).or_default();
            metrics.rejected = metrics.rejected.saturating_add(1);
            self.emit(
                at_ms,
                Decision::Rejected {
                    id,
                    reason: reason.to_owned(),
                },
            );
            return;
        }

        self.next_sequence = self.next_sequence.saturating_add(1);
        self.pending.push(Pending {
            workload,
            enqueued_at_ms: at_ms,
            sequence: self.next_sequence,
        });
        self.drain(at_ms);
        if self.pending.iter().any(|pending| pending.workload.id == id) {
            self.emit(
                at_ms,
                Decision::Queued {
                    id,
                    reason: reason.to_owned(),
                },
            );
        }
    }

    fn admission_block_reason(&self, workload: &Workload) -> &'static str {
        let tenant_limit_hit = self.tenant_active_count(&workload.tenant)
            >= self.config.tenant_limit(&workload.tenant);
        let resource_capacity_hit = match self.used.checked_add(workload.resources) {
            Some(total) => !total.fits_within(self.config.capacity),
            None => true,
        };
        match (resource_capacity_hit, tenant_limit_hit) {
            (true, true) => "resource_capacity_and_tenant_concurrency_limit",
            (true, false) => "resource_capacity",
            (false, true) => "tenant_concurrency_limit",
            (false, false) => "temporarily_unavailable",
        }
    }

    fn validate_record(&self, record: &Record, at_ms: u64) -> Result<(), String> {
        if at_ms < self.now_ms {
            return Err(format!(
                "trace time moved backwards: {at_ms} < {}",
                self.now_ms
            ));
        }
        if let Record::Admit { workload, .. } = record {
            workload.validate(
                self.config.capacity,
                self.config.tenant_limit(&workload.tenant),
            )?;
            at_ms.checked_add(workload.duration_ms).ok_or_else(|| {
                "workload duration end time exceeds the supported timestamp range".to_owned()
            })?;
            if self.seen_ids.contains(&workload.id) {
                return Err(format!("duplicate workload id: {}", workload.id));
            }
        }
        Ok(())
    }

    pub fn apply(&mut self, record: Record) -> Result<(), String> {
        let at_ms = match &record {
            Record::Admit { at_ms, .. }
            | Record::Release { at_ms, .. }
            | Record::Advance { at_ms } => *at_ms,
        };
        self.validate_record(&record, at_ms)?;

        self.now_ms = at_ms;
        self.expire_active(at_ms);
        self.expire_pending(at_ms);

        match record {
            Record::Advance { .. } => {}
            Record::Release { id, .. } => {
                if self.release_active(&id) {
                    self.emit(at_ms, Decision::Released { id });
                } else {
                    self.emit(at_ms, Decision::UnknownRelease { id });
                }
            }
            Record::Admit { workload, .. } => {
                self.seen_ids.insert(workload.id.clone());
                self.tenant_metrics
                    .entry(workload.tenant.clone())
                    .or_default();
                if workload
                    .deadline_ms
                    .is_some_and(|deadline| at_ms > deadline)
                {
                    let metrics = self.tenant_metrics.entry(workload.tenant).or_default();
                    metrics.rejected = metrics.rejected.saturating_add(1);
                    self.emit(
                        at_ms,
                        Decision::Rejected {
                            id: workload.id,
                            reason: "deadline_expired".into(),
                        },
                    );
                } else if self.pending.is_empty() {
                    let tenant_active = self.tenant_active_count(&workload.tenant);
                    if self.can_reserve(&workload, self.used, tenant_active) {
                        self.admit(workload, 0, at_ms);
                    } else {
                        let admitted_by_preemption = self.config.policy.permits_preemption()
                            && self.try_preempt_and_admit(workload.clone(), 0, at_ms);
                        if !admitted_by_preemption {
                            let reason = self.admission_block_reason(&workload);
                            self.reject_or_queue(workload, at_ms, reason);
                        }
                    }
                } else {
                    let reason = if self.can_reserve(
                        &workload,
                        self.used,
                        self.tenant_active_count(&workload.tenant),
                    ) {
                        "earlier_work_pending"
                    } else {
                        self.admission_block_reason(&workload)
                    };
                    self.reject_or_queue(workload, at_ms, reason);
                }
            }
        }

        self.drain(at_ms);
        Ok(())
    }

    pub fn report(self) -> Report {
        let average_wait_ms = if self.admitted_total == 0 {
            0.0
        } else {
            self.total_wait_ms as f64 / self.admitted_total as f64
        };
        let admitted_counts: Vec<f64> = self
            .tenant_metrics
            .values()
            .map(|metrics| metrics.admitted as f64)
            .collect();
        let count_sum = admitted_counts.iter().sum::<f64>();
        let count_squares = admitted_counts
            .iter()
            .map(|count| count * count)
            .sum::<f64>();
        let jain_fairness = if count_squares == 0.0 {
            1.0
        } else {
            count_sum * count_sum / (admitted_counts.len() as f64 * count_squares)
        };
        let tenant_metrics = self
            .tenant_metrics
            .into_iter()
            .map(|(tenant, mut metrics)| {
                metrics.mean_wait_ms = if metrics.admitted == 0 {
                    0.0
                } else {
                    metrics.wait_ms as f64 / metrics.admitted as f64
                };
                metrics.admission_share = if self.admitted_total == 0 {
                    0.0
                } else {
                    metrics.admitted as f64 / self.admitted_total as f64
                };
                (tenant, metrics)
            })
            .collect();
        let capacity = self.config.capacity;
        let utilization_fraction = UtilizationFraction {
            accelerator: utilization_fraction(self.used.accelerator_mb, capacity.accelerator_mb),
            cpu: utilization_fraction(self.used.cpu_millis, capacity.cpu_millis),
            host_memory: utilization_fraction(self.used.host_memory_mb, capacity.host_memory_mb),
        };
        Report {
            events: self.events,
            utilization: self.used,
            utilization_fraction,
            capacity,
            tenant_metrics,
            average_wait_ms,
            jain_fairness,
        }
    }
}

fn utilization_fraction(used: u64, capacity: u64) -> f64 {
    if capacity == 0 {
        0.0
    } else {
        used as f64 / capacity as f64
    }
}

pub fn replay(config: Config, records: impl IntoIterator<Item = Record>) -> Result<Report, String> {
    let mut engine = Engine::new(config)?;
    for record in records {
        engine.apply(record)?;
    }
    Ok(engine.report())
}
