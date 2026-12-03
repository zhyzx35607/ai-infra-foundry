//! Seeded state-machine generation, replay, coverage, and reduction.

pub mod model;

pub use model::{Action, Guard, MessageClass, Model, State, Transition};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Valid,
    Mutate,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Conversation {
    pub schema_version: u32,
    pub seed: u64,
    pub mode: Mode,
    pub events: Vec<Event>,
}

impl Default for Conversation {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            seed: 0,
            mode: Mode::Valid,
            events: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Event {
    pub message: String,
    #[serde(default = "empty_object")]
    pub data: Value,
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Coverage {
    pub states: BTreeSet<String>,
    pub transitions: BTreeSet<String>,
}

impl Coverage {
    pub fn merge(&mut self, other: &Self) {
        self.states.extend(other.states.iter().cloned());
        self.transitions.extend(other.transitions.iter().cloned());
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceStep {
    pub index: usize,
    pub from_state: String,
    pub message: String,
    pub accepted: bool,
    pub to_state: Option<String>,
    pub transition_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Failure {
    pub index: usize,
    pub kind: String,
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReplayReport {
    pub accepted: bool,
    pub final_state: String,
    pub trace: Vec<TraceStep>,
    pub coverage: Coverage,
    pub failure: Option<Failure>,
}

/// Replay one conversation and stop at the first rejected event.
pub fn replay(model: &Model, conversation: &Conversation) -> ReplayReport {
    let mut state = model.initial_state.clone();
    let mut context = BTreeMap::new();
    let mut coverage = Coverage::default();
    let mut trace = Vec::with_capacity(conversation.events.len());
    let mut failure = None;

    coverage.states.insert(state.clone());
    for (index, event) in conversation.events.iter().enumerate() {
        let from_state = state.clone();
        let Some(message) = model.message(&event.message) else {
            failure = Some(Failure {
                index,
                kind: "unknown_message".into(),
                detail: format!("message {:?} is not declared", event.message),
            });
            trace.push(rejected_step(index, from_state, event, None));
            break;
        };
        let _ = message;

        if model.state(&state).is_some_and(|current| current.terminal) {
            failure = Some(Failure {
                index,
                kind: "terminal_state".into(),
                detail: format!("state {state:?} is terminal"),
            });
            trace.push(rejected_step(index, from_state, event, None));
            break;
        }

        let matching: Vec<(usize, &Transition)> = model
            .transitions
            .iter()
            .enumerate()
            .filter(|(_, transition)| {
                transition.from == state && transition.message == event.message
            })
            .collect();
        let Some((transition_index, transition)) = matching
            .iter()
            .find(|(_, transition)| guards_match(&transition.guards, &event.data, &context))
            .copied()
        else {
            let kind = if matching.is_empty() {
                "no_transition"
            } else {
                "guard_failed"
            };
            failure = Some(Failure {
                index,
                kind: kind.into(),
                detail: if matching.is_empty() {
                    format!(
                        "no transition accepts {:?} in state {state:?}",
                        event.message
                    )
                } else {
                    format!("guards rejected {:?} in state {state:?}", event.message)
                },
            });
            trace.push(rejected_step(index, from_state, event, None));
            break;
        };

        let mut next_context = context.clone();
        if let Err(detail) = apply_actions(&transition.actions, &event.data, &mut next_context) {
            failure = Some(Failure {
                index,
                kind: "action_failed".into(),
                detail,
            });
            trace.push(rejected_step(index, from_state, event, None));
            break;
        }

        let transition_id = format!(
            "{} --{}--> {} [{}]",
            transition.from, transition.message, transition.to, transition_index
        );
        state.clone_from(&transition.to);
        context = next_context;
        coverage.states.insert(state.clone());
        coverage.transitions.insert(transition_id.clone());
        trace.push(TraceStep {
            index,
            from_state,
            message: event.message.clone(),
            accepted: true,
            to_state: Some(state.clone()),
            transition_id: Some(transition_id),
        });
    }

    ReplayReport {
        accepted: failure.is_none(),
        final_state: state,
        trace,
        coverage,
        failure,
    }
}

fn rejected_step(
    index: usize,
    from_state: String,
    event: &Event,
    to_state: Option<String>,
) -> TraceStep {
    TraceStep {
        index,
        from_state,
        message: event.message.clone(),
        accepted: false,
        to_state,
        transition_id: None,
    }
}

fn guards_match(guards: &[Guard], data: &Value, context: &BTreeMap<String, Value>) -> bool {
    guards.iter().all(|guard| match guard {
        Guard::FieldEquals { field, value } => data.get(field) == Some(value),
        Guard::FieldPresent { field } => data.get(field).is_some(),
        Guard::ContextEquals { key, value } => context.get(key) == Some(value),
        Guard::ContextPresent { key } => context.contains_key(key),
        Guard::FieldGreaterThan { field, value } => data
            .get(field)
            .and_then(Value::as_f64)
            .is_some_and(|actual| actual > *value),
    })
}

fn apply_actions(
    actions: &[Action],
    data: &Value,
    context: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    for action in actions {
        match action {
            Action::SetContext { key, value } => {
                context.insert(key.clone(), value.clone());
            }
            Action::CopyFieldToContext { field, key } => {
                let Some(value) = data.get(field) else {
                    return Err(format!("action cannot copy missing field {field:?}"));
                };
                context.insert(key.clone(), value.clone());
            }
            Action::RemoveContext { key } => {
                context.remove(key);
            }
        }
    }
    Ok(())
}

/// Generate `count` conversations using a fixed seed and event bound.
pub fn generate(
    model: &Model,
    seed: u64,
    count: usize,
    max_len: usize,
    mode: Mode,
) -> Result<Vec<Conversation>, String> {
    model.validate()?;
    let mut conversations = Vec::with_capacity(count);
    for sequence_index in 0..count {
        let sequence_seed = seed.wrapping_add(sequence_index as u64);
        let mut rng = SplitMix64::new(sequence_seed);
        let mut events = valid_events(model, max_len, &mut rng);
        if mode == Mode::Mutate && max_len > 0 {
            mutate_one(model, &mut events, max_len, &mut rng);
        }
        conversations.push(Conversation {
            schema_version: SCHEMA_VERSION,
            seed: sequence_seed,
            mode,
            events,
        });
    }
    Ok(conversations)
}

fn valid_events(model: &Model, max_len: usize, rng: &mut SplitMix64) -> Vec<Event> {
    let mut state = model.initial_state.clone();
    let mut context = BTreeMap::new();
    let mut events = Vec::with_capacity(max_len);
    for _ in 0..max_len {
        if model.state(&state).is_some_and(|current| current.terminal) {
            break;
        }
        let mut choices = Vec::new();
        for (transition_index, transition) in model.transitions.iter().enumerate() {
            if transition.from != state {
                continue;
            }
            let Some(message) = model.message(&transition.message) else {
                continue;
            };
            for data in payloads(message, &transition.guards, &transition.actions, &context) {
                if guards_match(&transition.guards, &data, &context) {
                    let mut candidate_context = context.clone();
                    if apply_actions(&transition.actions, &data, &mut candidate_context).is_ok() {
                        choices.push((transition_index, data));
                    }
                }
            }
        }
        let Some((transition_index, data)) = rng.choose(&choices).cloned() else {
            break;
        };
        let transition = &model.transitions[transition_index];
        if apply_actions(&transition.actions, &data, &mut context).is_err() {
            break;
        }
        events.push(Event {
            message: transition.message.clone(),
            data,
        });
        state.clone_from(&transition.to);
    }
    events
}

fn payloads(
    message: &MessageClass,
    guards: &[Guard],
    actions: &[Action],
    context: &BTreeMap<String, Value>,
) -> Vec<Value> {
    if !message.examples.is_empty() {
        return message.examples.clone();
    }
    let mut payload = Map::new();
    for guard in guards {
        match guard {
            Guard::FieldEquals { field, value } => {
                payload.insert(field.clone(), value.clone());
            }
            Guard::FieldPresent { field } => {
                payload.entry(field.clone()).or_insert(Value::Null);
            }
            Guard::FieldGreaterThan { field, value } => {
                let Some(next) = next_f64(*value) else {
                    return Vec::new();
                };
                let Some(number) = Number::from_f64(next) else {
                    return Vec::new();
                };
                payload.insert(field.clone(), Value::Number(number));
            }
            Guard::ContextEquals { .. } | Guard::ContextPresent { .. } => {}
        }
    }
    for action in actions {
        if let Action::CopyFieldToContext { field, .. } = action {
            payload.entry(field.clone()).or_insert(Value::Null);
        }
    }
    let payload = Value::Object(payload);
    if guards_match(guards, &payload, context) {
        vec![payload]
    } else {
        Vec::new()
    }
}

fn next_f64(value: f64) -> Option<f64> {
    if !value.is_finite() || value == f64::MAX {
        return None;
    }
    let bits = value.to_bits();
    let next_bits = if value >= 0.0 { bits + 1 } else { bits - 1 };
    let next = f64::from_bits(next_bits);
    (next.is_finite() && next > value).then_some(next)
}

fn mutate_one(model: &Model, events: &mut Vec<Event>, max_len: usize, rng: &mut SplitMix64) {
    let index = if events.is_empty() {
        0
    } else {
        rng.index(events.len())
    };
    let prefix = &events[..index];
    let mut invalid = Vec::new();
    for message in &model.messages {
        let samples = if message.examples.is_empty() {
            vec![empty_object()]
        } else {
            message.examples.clone()
        };
        for data in samples {
            let candidate = Event {
                message: message.name.clone(),
                data,
            };
            if fails_at(model, prefix, &candidate, index) {
                invalid.push(candidate);
            }
        }
    }
    let replacement = if invalid.is_empty() {
        Event {
            message: "__invalid_message__".into(),
            data: empty_object(),
        }
    } else {
        rng.choose(&invalid).cloned().unwrap_or_else(|| Event {
            message: "__invalid_message__".into(),
            data: empty_object(),
        })
    };
    if index < events.len() {
        events[index] = replacement;
    } else if events.len() < max_len {
        events.push(replacement);
    }
}

fn fails_at(model: &Model, prefix: &[Event], candidate: &Event, index: usize) -> bool {
    let mut conversation = Conversation::default();
    conversation.events.extend_from_slice(prefix);
    conversation.events.push(candidate.clone());
    replay(model, &conversation)
        .failure
        .is_some_and(|failure| failure.index == index)
}

/// Delete events deterministically while retaining the first failure class.
pub fn minimize(model: &Model, conversation: &Conversation) -> Result<Conversation, String> {
    model.validate()?;
    let Some(target) = replay(model, conversation).failure else {
        return Err("conversation does not fail; nothing to minimize".into());
    };
    let preserves_failure = |events: &[Event]| {
        let mut candidate = conversation.clone();
        candidate.events = events.to_vec();
        replay(model, &candidate)
            .failure
            .is_some_and(|failure| failure.kind == target.kind)
    };

    let mut events = conversation.events.clone();
    let mut partitions = 2usize;
    while !events.is_empty() {
        let chunk_size = events.len().div_ceil(partitions);
        let mut reduced = false;
        for start in (0..events.len()).step_by(chunk_size) {
            let end = (start + chunk_size).min(events.len());
            let mut candidate = events.clone();
            candidate.drain(start..end);
            if preserves_failure(&candidate) {
                events = candidate;
                partitions = partitions.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
        }
        if !reduced {
            if partitions >= events.len() {
                break;
            }
            partitions = (partitions * 2).min(events.len());
        }
    }

    let mut minimized = conversation.clone();
    minimized.events = events;
    Ok(minimized)
}

/// Merge coverage from a batch of replays into unique state and transition sets.
pub fn batch_coverage(reports: &[ReplayReport]) -> Coverage {
    let mut coverage = Coverage::default();
    for report in reports {
        coverage.merge(&report.coverage);
    }
    coverage
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn index(&mut self, len: usize) -> usize {
        ((u128::from(self.next()) * len as u128) >> 64) as usize
    }

    fn choose<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        (!items.is_empty()).then(|| &items[self.index(items.len())])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        serde_json::from_value(serde_json::json!({
            "name":"handshake",
            "initial_state":"new",
            "states":[{"name":"new"},{"name":"open"},{"name":"closed","terminal":true}],
            "messages":[
                {"name":"hello","examples":[{}]},
                {"name":"data","examples":[{"authorized":true}]},
                {"name":"bye","examples":[{}]}
            ],
            "transitions":[
                {"from":"new","message":"hello","to":"open","actions":[{"kind":"set_context","key":"session","value":"ready"}]},
                {"from":"open","message":"data","to":"open","guards":[{"kind":"field_equals","field":"authorized","value":true},{"kind":"context_equals","key":"session","value":"ready"}]},
                {"from":"open","message":"bye","to":"closed"}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn seeded_valid_and_mutated_paths_replay_with_transition_coverage() {
        let model = model();
        model.validate().unwrap();
        let first = generate(&model, 73, 4, 12, Mode::Valid).unwrap();
        let second = generate(&model, 73, 4, 12, Mode::Valid).unwrap();
        assert_eq!(first, second);
        let reports: Vec<_> = first.iter().map(|case| replay(&model, case)).collect();
        assert!(reports.iter().all(|report| report.accepted));
        let coverage = batch_coverage(&reports);
        assert!(coverage.states.contains("closed"));
        assert!(!coverage.transitions.is_empty());

        let mutated = generate(&model, 91, 1, 8, Mode::Mutate).unwrap();
        assert!(!replay(&model, &mutated[0]).accepted);
        assert!(mutated[0].events.len() <= 8);
    }

    #[test]
    fn reducer_preserves_failure_class_and_is_idempotent() {
        let model = model();
        let conversation = Conversation {
            events: vec![
                Event {
                    message: "hello".into(),
                    data: empty_object(),
                },
                Event {
                    message: "data".into(),
                    data: serde_json::json!({"authorized": true}),
                },
                Event {
                    message: "unknown".into(),
                    data: empty_object(),
                },
                Event {
                    message: "bye".into(),
                    data: empty_object(),
                },
            ],
            ..Conversation::default()
        };
        let minimized = minimize(&model, &conversation).unwrap();
        assert_eq!(minimized.events.len(), 1);
        assert_eq!(
            replay(&model, &minimized).failure.unwrap().kind,
            "unknown_message"
        );
        assert_eq!(minimize(&model, &minimized).unwrap(), minimized);
    }
}
