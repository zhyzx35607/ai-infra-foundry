use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Node { node: String },
    Link { from: String, to: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Fault {
    Delay { millis: u64 },
    Loss,
    Duplicate { copies: u32 },
    Restart,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event {
    pub start: u64,
    pub end: u64,
    pub order: u64,
    pub target: Target,
    pub fault: Fault,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Schedule {
    pub seed: u64,
    pub duration: u64,
    pub events: Vec<Event>,
}

/// JSONL begins with this record so replay metadata survives serialization.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "record", rename_all = "snake_case")]
pub enum ScheduleRecord {
    Schedule { seed: u64, duration: u64 },
    Event { #[serde(flatten)] event: Event },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub seed: u64,
    pub duration: u64,
    pub event_rate: f64,
    pub burst_probability: f64,
    pub max_burst: u32,
    pub scope: Scope,
    pub nodes: Vec<String>,
    #[serde(default = "default_link_probability")]
    pub link_probability: f64,
    #[serde(default = "default_fault_weights")]
    pub fault_weights: FaultWeights,
    #[serde(default)]
    pub max_events: usize,
    #[serde(default)]
    pub max_delay_millis: u64,
}
fn default_link_probability() -> f64 { 0.5 }
fn default_fault_weights() -> FaultWeights { FaultWeights { delay: 1.0, loss: 1.0, duplicate: 1.0, restart: 1.0 } }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaultWeights { pub delay: f64, pub loss: f64, pub duplicate: f64, pub restart: f64 }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope { PerNode, PerLink }
#[derive(Debug, PartialEq, Eq)]
pub enum ScheduleError { InvalidConfig(String), TooManyEvents { count: usize, limit: usize }, InvalidEvent { order: u64, reason: String } }
impl fmt::Display for ScheduleError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") } }
impl std::error::Error for ScheduleError {}

fn probability(v: f64) -> bool { (0.0..=1.0).contains(&v) && v.is_finite() }
fn validate_config(c: &Config) -> Result<(), ScheduleError> {
    if c.duration == 0 || c.nodes.is_empty() || c.nodes.iter().any(|n| n.is_empty()) { return Err(ScheduleError::InvalidConfig("duration and nonempty node names are required".into())); }
    if !probability(c.event_rate) || !probability(c.burst_probability) || !probability(c.link_probability) { return Err(ScheduleError::InvalidConfig("probabilities must be finite values in [0,1]".into())); }
    if c.max_burst == 0 || c.max_events == 0 { return Err(ScheduleError::InvalidConfig("max_burst and max_events must be positive".into())); }
    let w = [&c.fault_weights.delay, &c.fault_weights.loss, &c.fault_weights.duplicate, &c.fault_weights.restart];
    if w.iter().any(|x| !x.is_finite() || **x < 0.0) || w.iter().map(|x| **x).sum::<f64>() <= 0.0 { return Err(ScheduleError::InvalidConfig("fault weights must be nonnegative with positive total".into())); }
    if matches!(c.scope, Scope::PerLink) && c.nodes.len() < 2 { return Err(ScheduleError::InvalidConfig("per-link scope needs at least two nodes".into())); }
    Ok(())
}

// Small, version-stable SplitMix64 PRNG: the generated output does not depend on a crate RNG implementation.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15); let mut z = self.0; z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9); z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb); z ^ (z >> 31) }
    fn unit(&mut self) -> f64 { (self.next() >> 11) as f64 / ((1u64 << 53) as f64) }
    fn range(&mut self, n: u64) -> u64 { if n == 0 { 0 } else { self.next() % n } }
}

pub fn generate(c: &Config) -> Result<Schedule, ScheduleError> {
    validate_config(c)?;
    let mut rng = Rng(c.seed);
    let mut events = Vec::new();
    let mut tick = 0u64;
    let mut order = 0u64;
    while tick < c.duration {
        if rng.unit() < c.event_rate {
            let burst = if rng.unit() < c.burst_probability { 1 + rng.range(c.max_burst as u64) as u32 } else { 1 };
            for _ in 0..burst {
                if events.len() == c.max_events { return Err(ScheduleError::TooManyEvents { count: events.len() + 1, limit: c.max_events }); }
                let target = match c.scope {
                    Scope::PerNode => Target::Node { node: c.nodes[rng.range(c.nodes.len() as u64) as usize].clone() },
                    Scope::PerLink => { let a = rng.range(c.nodes.len() as u64) as usize; let mut b = rng.range((c.nodes.len()-1) as u64) as usize; if b >= a { b += 1; } Target::Link { from: c.nodes[a].clone(), to: c.nodes[b].clone() } }
                };
                let total = c.fault_weights.delay + c.fault_weights.loss + c.fault_weights.duplicate + c.fault_weights.restart;
                let choice = rng.unit() * total;
                let fault = if choice < c.fault_weights.delay { Fault::Delay { millis: 1 + rng.range(c.max_delay_millis.max(1)) } }
                    else if choice < c.fault_weights.delay + c.fault_weights.loss { Fault::Loss }
                    else if choice < c.fault_weights.delay + c.fault_weights.loss + c.fault_weights.duplicate { Fault::Duplicate { copies: 2 + rng.range(3) as u32 } }
                    else { Fault::Restart };
                events.push(Event { start: tick, end: (tick + 1).min(c.duration), order, target, fault }); order += 1;
            }
        }
        tick += 1;
    }
    let schedule = Schedule { seed: c.seed, duration: c.duration, events };
    validate(&schedule, c.max_events)?;
    Ok(schedule)
}

pub fn validate(s: &Schedule, max_events: usize) -> Result<(), ScheduleError> {
    if s.duration == 0 { return Err(ScheduleError::InvalidEvent { order: 0, reason: "duration must be positive".into() }); }
    if s.events.len() > max_events { return Err(ScheduleError::TooManyEvents { count: s.events.len(), limit: max_events }); }
    let mut orders = BTreeSet::new();
    for e in &s.events {
        if e.start >= e.end || e.end > s.duration { return Err(ScheduleError::InvalidEvent { order: e.order, reason: "interval must be nonempty and within schedule duration".into() }); }
        if !orders.insert(e.order) { return Err(ScheduleError::InvalidEvent { order: e.order, reason: "event order must be unique".into() }); }
        if let Fault::Duplicate { copies } = e.fault { if copies < 2 { return Err(ScheduleError::InvalidEvent { order: e.order, reason: "duplicate copies must be at least two".into() }); } }
        if let Fault::Delay { millis } = e.fault { if millis == 0 { return Err(ScheduleError::InvalidEvent { order: e.order, reason: "delay must be positive".into() }); } }
    }
    // Simultaneous faults on the same target and interval can contradict. Different fault kinds can coexist otherwise.
    for (i, a) in s.events.iter().enumerate() { for b in &s.events[i+1..] {
        if a.target == b.target && a.start < b.end && b.start < a.end && (a.fault == Fault::Loss || b.fault == Fault::Loss) && a.fault != b.fault {
            return Err(ScheduleError::InvalidEvent { order: b.order, reason: "loss overlaps another fault on the same target".into() });
        }
    }}
    Ok(())
}

pub fn to_jsonl(s: &Schedule) -> Result<String, serde_json::Error> {
    let mut out = String::new();
    out.push_str(&serde_json::to_string(&ScheduleRecord::Schedule { seed: s.seed, duration: s.duration })?);
    out.push('\n');
    for e in &s.events { out.push_str(&serde_json::to_string(&ScheduleRecord::Event { event: e.clone() })?); out.push('\n'); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> Config { Config { seed: 42, duration: 50, event_rate: 0.3, burst_probability: 0.5, max_burst: 3, scope: Scope::PerLink, nodes: vec!["a".into(), "b".into(), "c".into()], link_probability: 0.5, fault_weights: default_fault_weights(), max_events: 500, max_delay_millis: 100 } }
    #[test] fn seeded_output_is_replayable_and_bounded() { let c = config(); let a = to_jsonl(&generate(&c).unwrap()).unwrap(); let b = to_jsonl(&generate(&c).unwrap()).unwrap(); assert_eq!(a, b); assert!(!a.is_empty()); }
    #[test] fn validator_allows_ordered_overlaps_but_rejects_loss_conflict_and_range() {
        let target = Target::Node { node: "n".into() };
        let good = Schedule { seed: 1, duration: 10, events: vec![Event { start: 1, end: 5, order: 0, target: target.clone(), fault: Fault::Delay { millis: 2 } }, Event { start: 1, end: 4, order: 1, target: target.clone(), fault: Fault::Restart }] };
        assert!(validate(&good, 10).is_ok());
        let mut bad = good.clone(); bad.events.push(Event { start: 2, end: 3, order: 2, target: target.clone(), fault: Fault::Loss });
        assert!(validate(&bad, 10).is_err());
        bad.events[2].start = 9; bad.events[2].end = 11;
        assert!(matches!(validate(&bad, 10), Err(ScheduleError::InvalidEvent { .. })));
    }
}
