//! Serializable protocol model used by the generator and replay engine.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

/// A finite-state protocol description.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    pub initial_state: String,
    pub states: Vec<State>,
    #[serde(default)]
    pub messages: Vec<MessageClass>,
    #[serde(default)]
    pub transitions: Vec<Transition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    pub name: String,
    #[serde(default)]
    pub terminal: bool,
}

/// A message class may provide payload examples used as valid generator input.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageClass {
    pub name: String,
    #[serde(default)]
    pub examples: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transition {
    pub from: String,
    pub message: String,
    pub to: String,
    #[serde(default)]
    pub guards: Vec<Guard>,
    #[serde(default)]
    pub actions: Vec<Action>,
}

/// All guards on a transition must match. Field guards inspect the message
/// payload; context guards inspect conversation-local state.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Guard {
    FieldEquals { field: String, value: Value },
    FieldPresent { field: String },
    ContextEquals { key: String, value: Value },
    ContextPresent { key: String },
    FieldGreaterThan { field: String, value: f64 },
}

/// Actions are applied in listed order after a transition is accepted.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    SetContext { key: String, value: Value },
    CopyFieldToContext { field: String, key: String },
    RemoveContext { key: String },
}

impl Model {
    /// Read and validate a JSON model file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        let contents = std::fs::read_to_string(path.as_ref())
            .map_err(|error| format!("cannot read model {}: {error}", path.as_ref().display()))?;
        let model: Self = serde_json::from_str(&contents)
            .map_err(|error| format!("invalid model JSON: {error}"))?;
        model.validate()?;
        Ok(model)
    }

    /// Check model references and names before generation or replay.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("model name must not be empty".into());
        }
        if self.states.is_empty() {
            return Err("model must define at least one state".into());
        }

        let state_names =
            unique_names(self.states.iter().map(|state| state.name.as_str()), "state")?;
        let message_names = unique_names(
            self.messages.iter().map(|message| message.name.as_str()),
            "message",
        )?;

        if !state_names.contains(self.initial_state.as_str()) {
            return Err(format!(
                "initial state {:?} is not defined",
                self.initial_state
            ));
        }

        for transition in &self.transitions {
            if !state_names.contains(transition.from.as_str()) {
                return Err(format!(
                    "transition references undefined source state {:?}",
                    transition.from
                ));
            }
            if !state_names.contains(transition.to.as_str()) {
                return Err(format!(
                    "transition references undefined target state {:?}",
                    transition.to
                ));
            }
            if !message_names.contains(transition.message.as_str()) {
                return Err(format!(
                    "transition references undefined message {:?}",
                    transition.message
                ));
            }

            for guard in &transition.guards {
                match guard {
                    Guard::FieldEquals { field, .. }
                    | Guard::FieldPresent { field }
                    | Guard::FieldGreaterThan { field, .. } => {
                        ensure_nonempty(field, "guard field")?;
                    }
                    Guard::ContextEquals { key, .. } | Guard::ContextPresent { key } => {
                        ensure_nonempty(key, "guard context key")?;
                    }
                }
                if let Guard::FieldGreaterThan { value, .. } = guard {
                    if !value.is_finite() {
                        return Err("field_greater_than guard value must be finite".into());
                    }
                }
            }

            for action in &transition.actions {
                match action {
                    Action::SetContext { key, .. } | Action::RemoveContext { key } => {
                        ensure_nonempty(key, "action context key")?;
                    }
                    Action::CopyFieldToContext { field, key } => {
                        ensure_nonempty(field, "action field")?;
                        ensure_nonempty(key, "action context key")?;
                    }
                }
            }
        }

        Ok(())
    }

    pub fn state(&self, name: &str) -> Option<&State> {
        self.states.iter().find(|state| state.name == name)
    }

    pub fn message(&self, name: &str) -> Option<&MessageClass> {
        self.messages.iter().find(|message| message.name == name)
    }
}

fn unique_names<'a>(
    names: impl Iterator<Item = &'a str>,
    kind: &str,
) -> Result<HashSet<&'a str>, String> {
    let mut seen = HashSet::new();
    for name in names {
        ensure_nonempty(name, kind)?;
        if !seen.insert(name) {
            return Err(format!("duplicate {kind} name {name:?}"));
        }
    }
    Ok(seen)
}

fn ensure_nonempty(value: &str, description: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("{description} must not be empty"))
    } else {
        Ok(())
    }
}
