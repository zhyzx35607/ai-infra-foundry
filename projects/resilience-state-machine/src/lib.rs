use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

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

impl Policy {
    pub fn validate(&self) -> Result<(), String> {
        if self.failure_threshold == 0 {
            return Err("failure_threshold must be positive".into());
        }
        if self.half_open_probes == 0 {
            return Err("half_open_probes must be positive".into());
        }
        if self.concurrency == 0 {
            return Err("concurrency must be positive".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure,
    Timeout,
    Cancellation,
    ProbeSuccess,
    ProbeFailure,
}

impl Outcome {
    fn failed(self) -> bool {
        matches!(self, Self::Failure | Self::Timeout | Self::ProbeFailure)
    }
    fn successful(self) -> bool {
        matches!(self, Self::Success | Self::ProbeSuccess)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub at_ms: u64,
    pub id: String,
    #[serde(default)]
    pub duration_ms: u64,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    CircuitOpen,
    BulkheadFull,
    QueueFull,
    ProbeLimit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transition {
    pub at_ms: u64,
    pub from: BreakerState,
    pub to: BreakerState,
    pub reason: String,
}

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
    probes_started: usize,
    probes_completed: usize,
    config: Policy,
    transitions: Vec<Transition>,
}

impl Breaker {
    pub fn new(config: Policy) -> Self {
        Self {
            state: BreakerState::Closed,
            failures: VecDeque::new(),
            opened_at: None,
            probes_started: 0,
            probes_completed: 0,
            config,
            transitions: Vec::new(),
        }
    }
    fn transition(&mut self, at: u64, to: BreakerState, reason: &str) {
        let from = self.state;
        if from != to {
            self.state = to;
            self.transitions.push(Transition {
                at_ms: at,
                from,
                to,
                reason: reason.into(),
            });
        }
    }
    pub fn admit(&mut self, at: u64) -> Result<bool, RejectReason> {
        if self.state == BreakerState::Open {
            if at
                < self
                    .opened_at
                    .unwrap_or(at)
                    .saturating_add(self.config.open_ms)
            {
                return Err(RejectReason::CircuitOpen);
            }
            self.transition(at, BreakerState::HalfOpen, "cooldown_elapsed");
            self.probes_started = 0;
            self.probes_completed = 0;
        }
        if self.state == BreakerState::HalfOpen {
            if self.probes_started >= self.config.half_open_probes {
                return Err(RejectReason::ProbeLimit);
            }
            self.probes_started += 1;
            return Ok(true);
        }
        Ok(false)
    }
    pub fn complete(&mut self, at: u64, outcome: Outcome, probe: bool) {
        if probe {
            if outcome.failed() {
                self.opened_at = Some(at);
                self.transition(at, BreakerState::Open, "probe_failed");
            } else if outcome.successful() {
                self.probes_completed += 1;
                if self.probes_completed >= self.config.half_open_probes {
                    self.failures.clear();
                    self.opened_at = None;
                    self.transition(at, BreakerState::Closed, "probes_succeeded");
                }
            }
            return;
        }
        if self.state != BreakerState::Closed {
            return;
        }
        if outcome.failed() {
            self.failures.push_back(at);
            while self
                .failures
                .front()
                .is_some_and(|t| at.saturating_sub(*t) > self.config.window_ms)
            {
                self.failures.pop_front();
            }
            if self.failures.len() >= self.config.failure_threshold {
                self.opened_at = Some(at);
                self.transition(at, BreakerState::Open, "failure_threshold");
            }
        }
    }
    pub fn transitions(&self) -> &[Transition] {
        &self.transitions
    }
}

#[derive(Clone, Copy)]
struct Active {
    sequence: u64,
}
#[derive(Clone, Copy)]
struct Completion {
    at: u64,
    sequence: u64,
    outcome: Outcome,
    probe: bool,
}

pub fn replay(policy: &Policy, input: &[Event]) -> Report {
    let mut events = input.to_vec();
    events.sort_by(|a, b| a.at_ms.cmp(&b.at_ms).then_with(|| a.id.cmp(&b.id)));
    let mut breaker = Breaker::new(policy.clone());
    let mut active = Vec::<Active>::new();
    let mut queued = VecDeque::<(u64, u64, u64, Outcome, bool)>::new();
    let mut completions = BTreeMap::<(u64, u64), Completion>::new();
    let mut sequence = 0u64;
    let mut max_admitted = 0usize;
    let mut available = 0usize;
    let mut rejected_by = Vec::new();
    let mut outage_start = None;
    let mut recovery_ms = None;
    for event in events {
        while completions
            .first_key_value()
            .is_some_and(|((at, _), _)| *at <= event.at_ms)
        {
            let (_, completion) = completions.pop_first().expect("first completion exists");
            breaker.complete(completion.at, completion.outcome, completion.probe);
            active.retain(|work| work.sequence != completion.sequence);
            if !completion.probe && completion.outcome.successful() {
                available += 1;
            }
            if completion.outcome.failed() && outage_start.is_none() {
                outage_start = Some(completion.at);
            }
            if completion.outcome.successful() && breaker.state == BreakerState::Closed {
                if let Some(start) = outage_start {
                    recovery_ms = Some(completion.at.saturating_sub(start));
                    outage_start = None;
                }
            }
            while active.len() < policy.concurrency {
                let Some((arrived, duration, seq, outcome, probe)) = queued.pop_front() else {
                    break;
                };
                let start = completions
                    .last_key_value()
                    .map_or(completion.at, |((at, _), _)| *at)
                    .max(arrived);
                let finish = start.saturating_add(duration);
                active.push(Active { sequence: seq });
                completions.insert(
                    (finish, seq),
                    Completion {
                        at: finish,
                        sequence: seq,
                        outcome,
                        probe,
                    },
                );
            }
        }
        let probe = match breaker.admit(event.at_ms) {
            Err(reason) => {
                rejected_by.push(reason);
                continue;
            }
            Ok(v) => v,
        };
        sequence = sequence.saturating_add(1);
        let finish = event.at_ms.saturating_add(event.duration_ms);
        if active.len() >= policy.concurrency {
            if queued.len() >= policy.queue_limit {
                rejected_by.push(if probe {
                    RejectReason::BulkheadFull
                } else {
                    RejectReason::QueueFull
                });
                continue;
            }
            queued.push_back((
                event.at_ms,
                event.duration_ms,
                sequence,
                event.outcome,
                probe,
            ));
        } else {
            active.push(Active { sequence });
            completions.insert(
                (finish, sequence),
                Completion {
                    at: finish,
                    sequence,
                    outcome: event.outcome,
                    probe,
                },
            );
        }
        max_admitted = max_admitted.max(active.len() + queued.len());
        // Force zero-duration work to complete before another same-time event is admitted.
        while completions
            .first_key_value()
            .is_some_and(|((at, _), _)| *at <= event.at_ms)
        {
            let (_, completion) = completions.pop_first().expect("first completion exists");
            breaker.complete(completion.at, completion.outcome, completion.probe);
            active.retain(|work| work.sequence != completion.sequence);
            if !completion.probe && completion.outcome.successful() {
                available += 1;
            }
            if completion.outcome.failed() && outage_start.is_none() {
                outage_start = Some(completion.at);
            }
            if completion.outcome.successful() && breaker.state == BreakerState::Closed {
                if let Some(start) = outage_start {
                    recovery_ms = Some(completion.at.saturating_sub(start));
                    outage_start = None;
                }
            }
        }
    }
    while let Some((_, completion)) = completions.pop_first() {
        breaker.complete(completion.at, completion.outcome, completion.probe);
        if !completion.probe && completion.outcome.successful() {
            available += 1;
        }
        if completion.outcome.failed() && outage_start.is_none() {
            outage_start = Some(completion.at);
        }
        if completion.outcome.successful() && breaker.state == BreakerState::Closed {
            if let Some(start) = outage_start {
                recovery_ms = Some(completion.at.saturating_sub(start));
                outage_start = None;
            }
        }
    }
    Report {
        policy: policy.name.clone(),
        available,
        rejected: rejected_by.len(),
        rejected_by,
        recovery_ms,
        transitions: breaker.transitions().to_vec(),
        max_admitted,
    }
}

pub fn parse_jsonl<R: std::io::BufRead>(
    reader: R,
) -> Result<Vec<Event>, Box<dyn std::error::Error>> {
    reader
        .lines()
        .filter(|line| line.as_ref().map(|s| !s.trim().is_empty()).unwrap_or(true))
        .map(|line| Ok(serde_json::from_str(&line?)?))
        .collect()
}
