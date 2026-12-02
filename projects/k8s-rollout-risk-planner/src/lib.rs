use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

const MAX_REPLICAS: u32 = 100_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Deployment {
    pub replicas: u32,
    pub max_surge: u32,
    pub max_unavailable: u32,
    pub readiness_seconds: u64,
    pub termination_grace_seconds: u64,
    pub capacity: Option<u32>,
}

impl Default for Deployment {
    fn default() -> Self {
        Self { replicas: 3, max_surge: 1, max_unavailable: 0,
            readiness_seconds: 10, termination_grace_seconds: 30, capacity: None }
    }
}

impl Deployment {
    pub fn validate(&self) -> Result<(), Vec<Diagnostic>> {
        let mut errors = Vec::new();
        if self.replicas == 0 || self.replicas > MAX_REPLICAS { errors.push(Diagnostic { field: "replicas".into(), message: "must be between 1 and 100000".into() }); }
        if self.max_surge == 0 && self.max_unavailable == 0 { errors.push(Diagnostic { field: "strategy".into(), message: "max_surge and max_unavailable cannot both be zero".into() }); }
        if self.max_unavailable > self.replicas { errors.push(Diagnostic { field: "max_unavailable".into(), message: "cannot exceed replicas".into() }); }
        if self.max_surge > MAX_REPLICAS { errors.push(Diagnostic { field: "max_surge".into(), message: "exceeds supported limit".into() }); }
        if self.capacity.is_some_and(|c| c < self.replicas) { errors.push(Diagnostic { field: "capacity".into(), message: "must fit at least the desired replicas".into() }); }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario { pub name: String, #[serde(flatten)] pub deployment: Deployment }

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Input { pub deployment: Option<Deployment>, #[serde(default)] pub scenarios: Vec<Scenario> }

pub type RolloutConfig = Deployment;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic { pub field: String, pub message: String }

#[derive(Clone, Debug, Serialize)]
pub struct Step { pub time_seconds: u64, pub event: String, pub available: u32, pub available_replicas: u32, pub total: u32, pub total_replicas: u32, pub updated_ready: u32, pub ready_replicas: u32, pub unavailable_replicas: u32, pub bottleneck: String }

#[derive(Clone, Debug, Serialize)]
pub struct Report { pub schema_version: u8, pub desired_replicas: u32, pub steps: Vec<Step>, pub peak_replicas: u32, pub duration_seconds: u64, pub min_available: u32, pub minimum_available: u32, pub availability_shortfall: u32, pub capacity_shortfall: u32 }

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Event { Ready(u32), Terminated(u32) }

pub fn simulate(d: &Deployment) -> Result<Report, String> {
    d.validate().map_err(|errors| errors.iter().map(|e| format!("{}: {}", e.field, e.message)).collect::<Vec<_>>().join("; "))?;
    let mut old_ready = d.replicas;
    let mut old_terminating = 0u32;
    let mut new_ready = 0u32;
    let mut new_pending = 0u32;
    let mut events: BinaryHeap<Reverse<(u64, Event)>> = BinaryHeap::new();
    let mut now = 0u64;
    let mut steps = vec![Step { time_seconds: 0, event: "start".into(), available: d.replicas, available_replicas: d.replicas, total: d.replicas, total_replicas: d.replicas, updated_ready: 0, ready_replicas: 0, unavailable_replicas: 0, bottleneck: "none".into() }];
    let mut peak = d.replicas;
    let mut min_available = d.replicas;
    let mut cap_shortfall = 0;
    let mut iterations = 0usize;
    while new_ready < d.replicas || new_pending > 0 || old_ready > 0 || old_terminating > 0 {
        iterations += 1;
        if iterations > (d.replicas as usize * 8 + 32) { return Err("simulation did not converge".into()); }
        let capacity = d.capacity.unwrap_or(u32::MAX);
        let total_limit = d.replicas.saturating_add(d.max_surge);
        let unavailable_allowance = d.max_unavailable;
        let available = old_ready + new_ready;
        let can_terminate_old = old_ready > 0 && available > d.replicas.saturating_sub(unavailable_allowance);
        let mut progressed = false;

        // Terminate old replicas only when the unavailability budget permits it.
        if can_terminate_old && old_terminating == 0 {
            old_ready -= 1;
            old_terminating += 1;
            events.push(Reverse((now.saturating_add(d.termination_grace_seconds), Event::Terminated(0))));
            progressed = true;
        }

        let total = old_ready + old_terminating + new_ready + new_pending;
        if new_ready + new_pending < d.replicas && total < total_limit && total < capacity {
            new_pending += 1;
            let ready_at = now.saturating_add(d.readiness_seconds);
            events.push(Reverse((ready_at, Event::Ready(0))));
            progressed = true;
            peak = peak.max(total + 1);
        }
        if progressed {
            let total = old_ready + old_terminating + new_ready + new_pending;
            let available = old_ready + new_ready;
            let bottleneck = if new_pending > 0 && capacity <= total { "capacity" } else if old_terminating > 0 { "termination_grace" } else if new_pending > 0 { "readiness" } else { "rollout_limits" };
            cap_shortfall = cap_shortfall.max(total.saturating_sub(capacity));
            min_available = min_available.min(available);
            steps.push(Step { time_seconds: now, event: "schedule_or_terminate".into(), available, available_replicas: available, total, total_replicas: total, updated_ready: new_ready, ready_replicas: new_ready, unavailable_replicas: d.replicas.saturating_sub(available), bottleneck: bottleneck.into() });
        }
        if new_ready == d.replicas && old_ready == 0 && old_terminating == 0 && new_pending == 0 { break; }
        if let Some(Reverse((at, event))) = events.pop() {
            now = at;
            match event {
                Event::Ready(_) => { new_pending -= 1; new_ready += 1; }
                Event::Terminated(_) => { old_terminating -= 1; }
            }
            let total = old_ready + old_terminating + new_ready + new_pending;
            let available = old_ready + new_ready;
            min_available = min_available.min(available);
            let bottleneck = match event { Event::Ready(_) => "readiness", Event::Terminated(_) => "termination_grace" };
            steps.push(Step { time_seconds: now, event: match event { Event::Ready(_) => "replacement_ready", Event::Terminated(_) => "old_replica_terminated" }.into(), available, available_replicas: available, total, total_replicas: total, updated_ready: new_ready, ready_replicas: new_ready, unavailable_replicas: d.replicas.saturating_sub(available), bottleneck: bottleneck.into() });
        } else if !progressed {
            return Err("rollout is infeasible with the configured capacity and limits".into());
        }
    }
    let shortfall = d.replicas.saturating_sub(min_available);
    Ok(Report { schema_version: 1, desired_replicas: d.replicas, steps, peak_replicas: peak, duration_seconds: now, min_available, minimum_available: min_available, availability_shortfall: shortfall, capacity_shortfall: cap_shortfall })
}

pub fn compare(input: Input) -> Result<Vec<Report>, String> {
    if !input.scenarios.is_empty() {
        input.scenarios.iter().map(|s| simulate(&s.deployment)).collect()
    } else { simulate(&input.deployment.unwrap_or_default()).map(|r| vec![r]) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_rollout_preserves_availability() {
        let r=simulate(&Deployment { replicas: 3, readiness_seconds: 5, termination_grace_seconds: 2, ..Default::default() }).unwrap();
        assert_eq!(r.min_available, 3); assert_eq!(r.peak_replicas, 4); assert_eq!(r.duration_seconds, 21);
    }
    #[test]
    fn zero_surge_uses_unavailable_budget_and_capacity_can_block() {
        let d=Deployment { replicas: 2, max_surge: 0, max_unavailable: 1, capacity: Some(2), ..Default::default() };
        let r=simulate(&d).unwrap(); assert!(r.min_available <= 1); assert!(r.peak_replicas <= 2);
        let impossible=Deployment { replicas: 3, max_surge: 1, capacity: Some(2), ..Default::default() };
        assert!(simulate(&impossible).is_err());
    }
    #[test]
    fn invalid_limits_are_diagnostic() { let d=Deployment { max_surge: 0, max_unavailable: 0, ..Default::default() }; assert_eq!(d.validate().unwrap_err()[0].field, "strategy"); }
}
