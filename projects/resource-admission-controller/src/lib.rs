use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ResourceVector {
    pub accelerator_mb: u64,
    pub cpu_millis: u64,
    pub host_memory_mb: u64,
}
impl ResourceVector {
    fn fits(self, capacity: Self) -> bool {
        self.accelerator_mb <= capacity.accelerator_mb && self.cpu_millis <= capacity.cpu_millis && self.host_memory_mb <= capacity.host_memory_mb
    }
    fn checked_add(self, rhs: Self) -> Option<Self> {
        Some(Self { accelerator_mb: self.accelerator_mb.checked_add(rhs.accelerator_mb)?, cpu_millis: self.cpu_millis.checked_add(rhs.cpu_millis)?, host_memory_mb: self.host_memory_mb.checked_add(rhs.host_memory_mb)? })
    }
    fn saturating_sub(self, rhs: Self) -> Self {
        Self { accelerator_mb: self.accelerator_mb.saturating_sub(rhs.accelerator_mb), cpu_millis: self.cpu_millis.saturating_sub(rhs.cpu_millis), host_memory_mb: self.host_memory_mb.saturating_sub(rhs.host_memory_mb) }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub id: String,
    pub tenant: String,
    pub resources: ResourceVector,
    pub priority: i32,
    pub deadline_ms: Option<u64>,
    pub duration_ms: u64,
}
impl Workload {
    pub fn validate(&self, capacity: ResourceVector, tenant_limit: usize) -> Result<(), String> {
        if self.id.trim().is_empty() || self.tenant.trim().is_empty() { return Err("id and tenant must be non-empty".into()); }
        if self.duration_ms == 0 { return Err("duration_ms must be positive".into()); }
        if !self.resources.fits(capacity) { return Err("resource request exceeds total capacity".into()); }
        if tenant_limit == 0 { return Err("tenant limit must be positive".into()); }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag="kind", rename_all="snake_case")]
pub enum Policy {
    Queue { max_wait_ms: u64 },
    Preempt { max_wait_ms: u64 },
}
impl Default for Policy { fn default() -> Self { Self::Queue { max_wait_ms: u64::MAX } } }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config { pub capacity: ResourceVector, pub tenant_limits: BTreeMap<String, usize>, #[serde(default)] pub policy: Policy }
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.tenant_limits.values().any(|v| *v == 0) { return Err("tenant limits must be positive".into()); }
        Ok(())
    }
    fn limit(&self, tenant: &str) -> usize { self.tenant_limits.get(tenant).copied().unwrap_or(usize::MAX) }
    fn wait_limit(&self) -> u64 { match self.policy { Policy::Queue { max_wait_ms } | Policy::Preempt { max_wait_ms } => max_wait_ms } }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(tag="op", rename_all="snake_case")]
pub enum Record { Admit { at_ms: u64, workload: Workload }, Release { at_ms: u64, id: String }, Advance { at_ms: u64 } }
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag="decision", rename_all="snake_case")]
pub enum Decision { Admitted { id: String }, Queued { id: String, reason: String }, Rejected { id: String, reason: String }, Released { id: String }, UnknownRelease { id: String }, Expired { id: String }, Preempted { id: String } }
#[derive(Clone, Debug, Serialize)]
pub struct TraceEvent { pub at_ms: u64, pub result: Decision }
#[derive(Clone, Debug, Default, Serialize)]
pub struct TenantMetrics { pub admitted: u64, pub rejected: u64, pub wait_ms: u128, pub mean_wait_ms: f64 }
#[derive(Clone, Debug, Serialize)]
pub struct Report { pub events: Vec<TraceEvent>, pub utilization: ResourceVector, pub capacity: ResourceVector, pub tenant_metrics: BTreeMap<String, TenantMetrics>, pub average_wait_ms: f64 }
#[derive(Clone, Debug)]
struct Reservation { workload: Workload, started: u64 }
#[derive(Clone, Debug)]
struct Pending { workload: Workload, enqueued: u64, sequence: u64 }

pub struct Engine { config: Config, now: u64, used: ResourceVector, active: HashMap<String, Reservation>, pending: Vec<Pending>, sequence: u64, events: Vec<TraceEvent>, metrics: BTreeMap<String, TenantMetrics>, wait_total: u128, admitted_total: u64 }
impl Engine {
    pub fn new(config: Config) -> Result<Self, String> { config.validate()?; Ok(Self { config, now: 0, used: ResourceVector::default(), active: HashMap::new(), pending: Vec::new(), sequence: 0, events: Vec::new(), metrics: BTreeMap::new(), wait_total: 0, admitted_total: 0 }) }
    fn emit(&mut self, at: u64, result: Decision) { self.events.push(TraceEvent { at_ms: at, result }); }
    fn tenant_active(&self, tenant: &str) -> usize { self.active.values().filter(|r| r.workload.tenant == tenant).count() }
    fn available(&self) -> ResourceVector { self.config.capacity.saturating_sub(self.used) }
    fn fits_now(&self, w: &Workload) -> bool { w.resources.fits(self.available()) && self.tenant_active(&w.tenant) < self.config.limit(&w.tenant) }
    fn admit(&mut self, w: Workload, wait: u64, at: u64) {
        self.used = self.used.checked_add(w.resources).expect("validated capacity prevents overflow");
        self.active.insert(w.id.clone(), Reservation { workload: w.clone(), started: at });
        let m = self.metrics.entry(w.tenant.clone()).or_default(); m.admitted += 1; m.wait_ms += u128::from(wait);
        self.wait_total += u128::from(wait); self.admitted_total += 1;
        self.emit(at, Decision::Admitted { id: w.id });
    }
    fn release_internal(&mut self, id: &str, at: u64, emit: bool) -> bool {
        if let Some(r) = self.active.remove(id) { let _elapsed = at.saturating_sub(r.started); self.used = self.used.saturating_sub(r.workload.resources); if emit { self.emit(at, Decision::Released { id: id.into() }); } true } else { false }
    }
    fn drain(&mut self, at: u64) {
        let max_wait = self.config.wait_limit();
        let expired: Vec<usize> = self.pending.iter().enumerate().filter(|(_,p)| at.saturating_sub(p.enqueued) > max_wait).map(|(i,_)| i).collect();
        for i in expired.into_iter().rev() {
            let p = self.pending.remove(i);
            self.metrics.entry(p.workload.tenant).or_default().rejected += 1;
            self.emit(at, Decision::Expired { id: p.workload.id });
        }
        loop {
            self.pending.sort_by(|a,b| b.workload.priority.cmp(&a.workload.priority).then_with(|| a.enqueued.cmp(&b.enqueued)).then_with(|| a.sequence.cmp(&b.sequence)));
            let pos = self.pending.iter().position(|p| self.fits_now(&p.workload) && p.workload.deadline_ms.is_none_or(|deadline| at <= deadline));
            let Some(i) = pos else { break };
            let p = self.pending.remove(i);
            if p.workload.deadline_ms.is_some_and(|deadline| at > deadline) {
                self.metrics.entry(p.workload.tenant).or_default().rejected += 1;
                self.emit(at, Decision::Expired { id: p.workload.id });
            } else { self.admit(p.workload, at.saturating_sub(p.enqueued), at); }
        }
    }
    pub fn apply(&mut self, record: Record) -> Result<(), String> {
        let at = match &record { Record::Admit { at_ms, .. } | Record::Release { at_ms, .. } | Record::Advance { at_ms } => *at_ms };
        if at < self.now { return Err(format!("trace time moved backwards: {at} < {}", self.now)); }
        self.now = at;
        let expired: Vec<String> = self.active.iter().filter(|(_,r)| r.started.saturating_add(r.workload.duration_ms) <= at).map(|(id,_)| id.clone()).collect();
        for id in expired { self.release_internal(&id, at, true); }
        match record {
            Record::Advance { .. } => {},
            Record::Release { id, .. } => if !self.release_internal(&id, at, true) { self.emit(at, Decision::UnknownRelease { id }); },
            Record::Admit { workload, .. } => {
                workload.validate(self.config.capacity, self.config.limit(&workload.tenant))?;
                if self.active.contains_key(&workload.id) || self.pending.iter().any(|p| p.workload.id == workload.id) { return Err(format!("duplicate workload id: {}", workload.id)); }
                if workload.deadline_ms.is_some_and(|deadline| at > deadline) {
                    self.metrics.entry(workload.tenant.clone()).or_default().rejected += 1;
                    self.emit(at, Decision::Rejected { id: workload.id, reason: "deadline_expired".into() });
                } else if self.fits_now(&workload) { self.admit(workload, 0, at); }
                else {
                    let can_preempt = matches!(self.config.policy, Policy::Preempt { .. });
                    if can_preempt {
                        let mut victims: Vec<(i32, String)> = self.active.iter().filter(|(_,r)| r.workload.priority < workload.priority).map(|(id,r)| (r.workload.priority,id.clone())).collect();
                        victims.sort();
                        let original_used = self.used;
                        let original_active = self.active.clone();
                        let event_start = self.events.len();
                        for (_, id) in victims {
                            self.release_internal(&id, at, false); self.emit(at, Decision::Preempted { id });
                            if self.fits_now(&workload) { break; }
                        }
                        if self.fits_now(&workload) && workload.deadline_ms.is_none_or(|deadline| at <= deadline) { self.admit(workload, 0, at); }
                        else {
                            self.used = original_used; self.active = original_active;
                            self.events.truncate(event_start);
                            self.reject_or_queue(workload, at, "insufficient_resources_or_tenant_limit");
                        }
                    } else { self.reject_or_queue(workload, at, "insufficient_resources_or_tenant_limit"); }
                }
            }
        }
        self.drain(at);
        Ok(())
    }
    fn reject_or_queue(&mut self, workload: Workload, at: u64, reason: &str) {
        let tenant = workload.tenant.clone();
        self.sequence += 1;
        let max_wait = self.config.wait_limit();
        if max_wait == 0 { self.metrics.entry(tenant).or_default().rejected += 1; self.emit(at, Decision::Rejected { id: workload.id, reason: reason.into() }); }
        else { self.pending.push(Pending { workload: workload.clone(), enqueued: at, sequence: self.sequence }); self.emit(at, Decision::Queued { id: workload.id, reason: reason.into() }); }
    }
    pub fn report(self) -> Report {
        let capacity = self.config.capacity;
        let average_wait_ms = if self.admitted_total == 0 { 0.0 } else { self.wait_total as f64 / self.admitted_total as f64 };
        let mut tenant_metrics = self.metrics;
        for metric in tenant_metrics.values_mut() { metric.mean_wait_ms = if metric.admitted == 0 { 0.0 } else { metric.wait_ms as f64 / metric.admitted as f64 }; }
        Report { events: self.events, utilization: self.used, capacity, tenant_metrics, average_wait_ms }
    }
}
pub fn replay(config: Config, records: impl IntoIterator<Item=Record>) -> Result<Report, String> { let mut engine = Engine::new(config)?; for record in records { engine.apply(record)?; } Ok(engine.report()) }

#[cfg(test)]
mod tests {
    use super::*;
    fn config(policy: Policy) -> Config { Config { capacity: ResourceVector { accelerator_mb: 100, cpu_millis: 4000, host_memory_mb: 1024 }, tenant_limits: BTreeMap::from([("a".into(), 1), ("b".into(), 2)]), policy } }
    fn work(id: &str, tenant: &str, accel: u64, priority: i32) -> Workload { Workload { id:id.into(), tenant:tenant.into(), resources:ResourceVector { accelerator_mb:accel, cpu_millis:1000, host_memory_mb:128 }, priority, deadline_ms:None, duration_ms:50 } }
    #[test] fn reservations_are_atomic_queue_then_release_and_admit() {
        let r = replay(config(Policy::Queue { max_wait_ms:100 }), [Record::Admit { at_ms:0, workload:work("x","a",80,1) }, Record::Admit { at_ms:1, workload:work("y","b",30,1) }, Record::Release { at_ms:10,id:"x".into() }]).unwrap();
        assert_eq!(r.utilization.accelerator_mb,30);
        assert!(matches!(r.events[1].result, Decision::Queued { .. }));
        assert!(matches!(r.events.last().unwrap().result, Decision::Admitted { .. }));
        assert_eq!(r.tenant_metrics["b"].wait_ms,9);
    }
    #[test] fn preemption_is_priority_aware_and_replay_is_deterministic() {
        let trace = [Record::Admit {at_ms:0,workload:work("batch","a",80,1)},Record::Admit {at_ms:1,workload:work("serve","b",70,9)}];
        let first = replay(config(Policy::Preempt { max_wait_ms:10 }),trace.clone()).unwrap();
        let second = replay(config(Policy::Preempt { max_wait_ms:10 }),trace).unwrap();
        assert_eq!(serde_json::to_string(&first.events).unwrap(),serde_json::to_string(&second.events).unwrap());
        assert!(first.events.iter().any(|e| matches!(e.result,Decision::Preempted { .. })));
        assert_eq!(first.utilization.accelerator_mb,70);
    }
    #[test] fn oversized_request_and_time_regression_are_errors() {
        assert!(Workload { resources:ResourceVector { accelerator_mb:101,..ResourceVector::default() }, ..work("x","a",1,0) }.validate(ResourceVector { accelerator_mb:100,..ResourceVector::default() },1).is_err());
        let mut e=Engine::new(config(Policy::Queue {max_wait_ms:1})).unwrap();
        e.apply(Record::Advance {at_ms:2}).unwrap(); assert!(e.apply(Record::Advance {at_ms:1}).is_err());
    }
}
