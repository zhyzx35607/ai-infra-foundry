use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Active,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Call {
        id: String,
        retry_of: Option<String>,
    },
    Result {
        id: String,
    },
    Cancel {
        id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rules {
    pub allow_retry: bool,
    pub allow_cancel_active: bool,
    pub allow_result_after_cancel: bool,
    pub max_calls: usize,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            allow_retry: true,
            allow_cancel_active: true,
            allow_result_after_cancel: false,
            max_calls: 8,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Trace {
    pub seed: u64,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Violation {
    pub invariant: String,
    pub event_index: usize,
    pub call_id: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct ProtocolState {
    calls: BTreeMap<String, Phase>,
    retries: BTreeMap<String, BTreeSet<String>>,
}

impl ProtocolState {
    pub fn phase(&self, id: &str) -> Option<Phase> {
        self.calls.get(id).copied()
    }
    pub fn apply(&mut self, event: &Event, index: usize, rules: &Rules) -> Result<(), Violation> {
        let (id, invariant, detail) = match event {
            Event::Call { id, retry_of } => {
                if self.calls.contains_key(id) {
                    return Err(fail("duplicate_call", index, id, "call id already exists"));
                }
                if self.calls.len() >= rules.max_calls {
                    return Err(fail("call_limit", index, id, "maximum call count exceeded"));
                }
                if let Some(parent) = retry_of {
                    if !rules.allow_retry {
                        return Err(fail("retry_disabled", index, id, "retry is disabled"));
                    }
                    match self.calls.get(parent) {
                        Some(Phase::Completed) => {}
                        Some(_) => {
                            return Err(fail(
                                "illegal_retry_state",
                                index,
                                id,
                                "retry parent is not completed",
                            ))
                        }
                        None => {
                            return Err(fail(
                                "orphan_retry",
                                index,
                                id,
                                "retry parent does not exist",
                            ))
                        }
                    }
                    self.retries
                        .entry(parent.clone())
                        .or_default()
                        .insert(id.clone());
                }
                self.calls.insert(id.clone(), Phase::Active);
                return Ok(());
            }
            Event::Result { id } => match self.calls.get(id) {
                None => (id, "orphan_result", "result has no matching call"),
                Some(Phase::Completed) => (id, "duplicate_completion", "call already completed"),
                Some(Phase::Cancelled) if !rules.allow_result_after_cancel => {
                    (id, "result_after_cancel", "cancelled call cannot complete")
                }
                Some(_) => {
                    self.calls.insert(id.clone(), Phase::Completed);
                    return Ok(());
                }
            },
            Event::Cancel { id } => match self.calls.get(id) {
                None => (id, "orphan_cancel", "cancel has no matching call"),
                Some(Phase::Completed) => (
                    id,
                    "cancel_after_completion",
                    "completed call cannot be cancelled",
                ),
                Some(Phase::Cancelled) => (id, "duplicate_cancel", "call already cancelled"),
                Some(Phase::Active) if !rules.allow_cancel_active => {
                    (id, "cancel_disabled", "cancellation is disabled")
                }
                Some(Phase::Active) => {
                    self.calls.insert(id.clone(), Phase::Cancelled);
                    return Ok(());
                }
            },
        };
        Err(fail(invariant, index, id, detail))
    }
    pub fn check(&self, trace: &Trace, rules: &Rules) -> Option<Violation> {
        let mut state = Self::default();
        for (i, event) in trace.events.iter().enumerate() {
            if let Err(v) = state.apply(event, i, rules) {
                return Some(v);
            }
        }
        None
    }
}
fn fail(invariant: &str, event_index: usize, call_id: &str, detail: &str) -> Violation {
    Violation {
        invariant: invariant.into(),
        event_index,
        call_id: call_id.into(),
        detail: detail.into(),
    }
}

#[derive(Clone)]
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn index(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }
}

pub fn generate(seed: u64, steps: usize, rules: &Rules, inject: Option<&str>) -> Trace {
    let mut rng = Rng::new(seed);
    let mut trace = Trace {
        seed,
        events: Vec::new(),
    };
    let mut state = ProtocolState::default();
    let mut next_id = 0usize;
    for _ in 0..steps {
        let active: Vec<_> = state
            .calls
            .iter()
            .filter(|(_, p)| **p == Phase::Active)
            .map(|(id, _)| id.clone())
            .collect();
        let completed: Vec<_> = state
            .calls
            .iter()
            .filter(|(_, p)| **p == Phase::Completed)
            .map(|(id, _)| id.clone())
            .collect();
        let choices = if active.is_empty() { 2 } else { 4 };
        let event = match rng.index(choices) {
            0 if next_id < rules.max_calls => {
                let id = format!("c{next_id}");
                next_id += 1;
                Event::Call { id, retry_of: None }
            }
            1 if !active.is_empty() => Event::Result {
                id: active[rng.index(active.len())].clone(),
            },
            2 if !active.is_empty() => Event::Cancel {
                id: active[rng.index(active.len())].clone(),
            },
            _ if rules.allow_retry && !completed.is_empty() && next_id < rules.max_calls => {
                let id = format!("c{next_id}");
                next_id += 1;
                Event::Call {
                    id,
                    retry_of: Some(completed[rng.index(completed.len())].clone()),
                }
            }
            _ => continue,
        };
        let idx = trace.events.len();
        if state.apply(&event, idx, rules).is_ok() {
            trace.events.push(event);
        }
    }
    if let Some(kind) = inject {
        match kind {
            "duplicate_completion" => {
                let id = "bad".to_string();
                trace.events.extend([
                    Event::Call {
                        id: id.clone(),
                        retry_of: None,
                    },
                    Event::Result { id: id.clone() },
                    Event::Result { id },
                ]);
            }
            "orphan_result" => trace.events.push(Event::Result {
                id: "orphan".into(),
            }),
            "cancel_after_completion" => {
                let id = "bad".to_string();
                trace.events.extend([
                    Event::Call {
                        id: id.clone(),
                        retry_of: None,
                    },
                    Event::Result { id: id.clone() },
                    Event::Cancel { id },
                ]);
            }
            _ => {}
        }
    }
    trace
}

pub fn minimize(trace: &Trace, rules: &Rules, invariant: &str) -> Trace {
    let fails = |candidate: &Trace| {
        ProtocolState::default()
            .check(candidate, rules)
            .is_some_and(|v| v.invariant == invariant)
    };
    let mut current = trace.clone();
    let mut granularity = 2;
    while !current.events.is_empty() {
        let chunk = current.events.len().div_ceil(granularity);
        let mut reduced = false;
        for start in (0..current.events.len()).step_by(chunk.max(1)) {
            let end = (start + chunk).min(current.events.len());
            let mut candidate = current.clone();
            candidate.events.drain(start..end);
            if fails(&candidate) {
                current = candidate;
                granularity = granularity.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
        }
        if !reduced {
            if granularity >= current.events.len() {
                break;
            }
            granularity = (granularity * 2).min(current.events.len());
        }
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classifies_and_minimizes_targeted_violations_deterministically() {
        let rules = Rules::default();
        for (kind, expected) in [
            ("duplicate_completion", "duplicate_completion"),
            ("orphan_result", "orphan_result"),
            ("cancel_after_completion", "cancel_after_completion"),
        ] {
            let trace = generate(17, 0, &rules, Some(kind));
            let violation = ProtocolState::default().check(&trace, &rules).unwrap();
            assert_eq!(violation.invariant, expected);
            let a = minimize(&trace, &rules, expected);
            let b = minimize(&trace, &rules, expected);
            assert_eq!(a, b);
            assert_eq!(a.events.len(), if kind == "orphan_result" { 1 } else { 3 });
            assert_eq!(
                ProtocolState::default()
                    .check(&a, &rules)
                    .unwrap()
                    .invariant,
                expected
            );
        }
    }
    #[test]
    fn generated_valid_sequences_obey_model_and_seed() {
        let rules = Rules::default();
        let a = generate(99, 80, &rules, None);
        assert_eq!(a, generate(99, 80, &rules, None));
        assert!(ProtocolState::default().check(&a, &rules).is_none());
    }
}
