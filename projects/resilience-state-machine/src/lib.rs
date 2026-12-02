use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    pub failure_threshold: usize,
    pub window_ms: u64,
    pub open_ms: u64,
    pub half_open_probes: usize,
    pub concurrency: usize,
    pub queue_limit: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome { Success, Failure, Timeout, Cancellation, ProbeSuccess, ProbeFailure }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event { pub at_ms: u64, pub id: String, #[serde(default)] pub duration_ms: u64, pub outcome: Outcome }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakerState { Closed, Open, HalfOpen }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason { CircuitOpen, BulkheadFull, QueueFull, ProbeLimit }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transition { pub at_ms: u64, pub from: BreakerState, pub to: BreakerState, pub reason: String }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub policy: String,
    pub available: usize,
    pub rejected: usize,
    pub rejected_by: Vec<RejectReason>,
    pub recovery_ms: Option<u64>,
    pub transitions: Vec<Transition>,
    pub max_admitted: usize,
}

pub struct Breaker {
    pub state: BreakerState,
    failures: VecDeque<u64>,
    opened_at: Option<u64>,
    probes: usize,
    probe_successes: usize,
    config: Policy,
    transitions: Vec<Transition>,
}

impl Breaker {
    pub fn new(config: Policy) -> Self { Self { state: BreakerState::Closed, failures: VecDeque::new(), opened_at: None, probes: 0, probe_successes: 0, config, transitions: Vec::new() } }
    fn transition(&mut self, at: u64, to: BreakerState, reason: &str) {
        let from = self.state;
        if from != to { self.state = to; self.transitions.push(Transition { at_ms: at, from, to, reason: reason.into() }); }
    }
    pub fn admit(&mut self, at: u64) -> Result<bool, RejectReason> {
        if self.state == BreakerState::Open {
            if at < self.opened_at.unwrap_or(at).saturating_add(self.config.open_ms) { return Err(RejectReason::CircuitOpen); }
            self.transition(at, BreakerState::HalfOpen, "cooldown_elapsed"); self.probes = 0; self.probe_successes = 0;
        }
        if self.state == BreakerState::HalfOpen {
            if self.probes >= self.config.half_open_probes { return Err(RejectReason::ProbeLimit); }
            self.probes += 1; return Ok(true);
        }
        Ok(false)
    }
    pub fn complete(&mut self, at: u64, outcome: Outcome, probe: bool) {
        if probe || self.state == BreakerState::HalfOpen {
            match outcome {
                Outcome::Success | Outcome::ProbeSuccess => { self.probe_successes += 1; if self.probe_successes >= self.config.half_open_probes { self.failures.clear(); self.opened_at = None; self.transition(at, BreakerState::Closed, "probes_succeeded"); } }
                _ => { self.opened_at = Some(at); self.transition(at, BreakerState::Open, "probe_failed"); }
            }
            return;
        }
        if matches!(outcome, Outcome::Failure | Outcome::Timeout) {
            self.failures.push_back(at);
            while self.failures.front().is_some_and(|t| at.saturating_sub(*t) > self.config.window_ms) { self.failures.pop_front(); }
            if self.failures.len() >= self.config.failure_threshold { self.opened_at = Some(at); self.transition(at, BreakerState::Open, "failure_threshold"); }
        }
    }
    pub fn transitions(&self) -> &[Transition] { &self.transitions }
}

pub fn replay(policy: &Policy, events: &[Event]) -> Report {
    let mut events = events.to_vec(); events.sort_by(|a,b| a.at_ms.cmp(&b.at_ms).then_with(|| a.id.cmp(&b.id)));
    let mut breaker = Breaker::new(policy.clone());
    let mut active = 0usize; let mut queued_until = VecDeque::<u64>::new(); let mut active_until = VecDeque::<u64>::new(); let mut max_admitted = 0usize;
    let mut available = 0; let mut rejected_by = Vec::new(); let mut outage_start = None; let mut recovery_ms = None;
    for e in events {
        while active_until.front().is_some_and(|until| *until <= e.at_ms) { active_until.pop_front(); active = active.saturating_sub(1); }
        while queued_until.front().is_some_and(|until| *until <= e.at_ms) { queued_until.pop_front(); }
        let probe = match breaker.admit(e.at_ms) { Err(reason) => { rejected_by.push(reason); continue; }, Ok(v) => v };
        let finish = e.at_ms.saturating_add(e.duration_ms);
        if active >= policy.concurrency {
            if queued_until.len() >= policy.queue_limit { rejected_by.push(RejectReason::QueueFull); continue; }
            queued_until.push_back(finish);
        } else { active += 1; active_until.push_back(finish); }
        max_admitted = max_admitted.max(active + queued_until.len());
        let was_open = breaker.state != BreakerState::Closed;
        breaker.complete(e.at_ms, e.outcome, probe);
        if matches!(e.outcome, Outcome::Failure | Outcome::Timeout | Outcome::ProbeFailure) && outage_start.is_none() { outage_start = Some(e.at_ms); }
        if matches!(e.outcome, Outcome::Success | Outcome::ProbeSuccess) { available += 1; if was_open && breaker.state == BreakerState::Closed { recovery_ms = outage_start.map(|s| e.at_ms.saturating_sub(s)); } }
    }
    Report { policy: policy.name.clone(), available, rejected: rejected_by.len(), rejected_by, recovery_ms, transitions: breaker.transitions().to_vec(), max_admitted }
}

pub fn parse_jsonl<R: std::io::BufRead>(reader: R) -> Result<Vec<Event>, Box<dyn std::error::Error>> {
    reader.lines().filter(|line| line.as_ref().map(|s| !s.trim().is_empty()).unwrap_or(true)).map(|line| Ok(serde_json::from_str(&line?)?)).collect()
}
