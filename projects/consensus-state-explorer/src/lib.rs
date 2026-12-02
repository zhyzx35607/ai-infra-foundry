use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Model {
    pub nodes: Vec<NodeSpec>,
    pub initial: Vec<BTreeMap<String, String>>,
    pub transitions: Vec<Transition>,
    pub invariants: Vec<Invariant>,
    #[serde(default = "default_message_bound")]
    pub max_messages: usize,
}
fn default_message_bound() -> usize {
    8
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeSpec {
    pub id: String,
    pub variables: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Transition {
    pub name: String,
    pub node: String,
    #[serde(default)]
    pub when: Vec<Condition>,
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    #[serde(default)]
    pub send: Option<MessageTemplate>,
    #[serde(default)]
    pub receive: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Condition {
    pub var: String,
    pub equals: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageTemplate {
    pub to: String,
    pub kind: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Invariant {
    pub name: String,
    #[serde(default)]
    pub when: Vec<Condition>,
    #[serde(default)]
    pub all_nodes: bool,
    #[serde(default)]
    pub all_equal: Option<String>,
    #[serde(default)]
    pub ignore_value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Message {
    pub from: usize,
    pub to: usize,
    pub kind: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct State {
    pub vars: Vec<BTreeMap<String, String>>,
    pub crashed: Vec<bool>,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Transition { name: String, node: String },
    Lose { message: Message },
    Duplicate { message: Message },
    Crash { node: String },
    Restart { node: String },
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Step {
    pub action: Action,
    pub state: State,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counterexample {
    pub invariant: String,
    pub depth: usize,
    pub trace: Vec<Step>,
    pub failed_state: State,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub explored: usize,
    pub duplicate_states: usize,
    pub truncated: bool,
    pub counterexample: Option<Counterexample>,
}

#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub max_states: usize,
    pub max_depth: usize,
}
impl Default for Bounds {
    fn default() -> Self {
        Self {
            max_states: 100_000,
            max_depth: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelError(String);
impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ModelError {}

impl Model {
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.nodes.is_empty() || self.initial.len() != self.nodes.len() {
            return Err(ModelError("initial state must define every node".into()));
        }
        let mut ids = std::collections::BTreeSet::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if !ids.insert(node.id.as_str()) {
                return Err(ModelError(format!("duplicate node {}", node.id)));
            }
            for (var, values) in &node.variables {
                if values.is_empty()
                    || !self.initial[i].get(var).is_some_and(|v| values.contains(v))
                {
                    return Err(ModelError(format!(
                        "invalid or missing initial value for {}.{}",
                        node.id, var
                    )));
                }
            }
            if self.initial[i].len() != node.variables.len() {
                return Err(ModelError(format!(
                    "unknown initial variable on {}",
                    node.id
                )));
            }
        }
        for t in &self.transitions {
            let n = self.node_index(&t.node)?;
            for c in &t.when {
                self.check_var(n, &c.var, &c.equals)?;
            }
            for (v, value) in &t.set {
                self.check_var(n, v, value)?;
            }
            if let Some(m) = &t.send {
                self.node_index(&m.to)?;
            }
            if t.receive.is_some() && t.send.is_some() {
                return Err(ModelError(format!(
                    "{} cannot send and receive in one transition",
                    t.name
                )));
            }
        }
        for inv in &self.invariants {
            for c in &inv.when {
                let n = self
                    .nodes
                    .iter()
                    .position(|node| node.variables.contains_key(&c.var))
                    .ok_or_else(|| ModelError(format!("unknown invariant variable {}", c.var)))?;
                self.check_var(n, &c.var, &c.equals)?;
            }
            if let Some(var) = &inv.all_equal {
                if self
                    .nodes
                    .iter()
                    .any(|node| !node.variables.contains_key(var))
                {
                    return Err(ModelError(format!(
                        "all_equal variable {var} must exist on every node"
                    )));
                }
            }
            if inv.all_equal.is_none() && inv.when.is_empty() {
                return Err(ModelError(format!(
                    "invariant {} needs a predicate",
                    inv.name
                )));
            }
        }
        Ok(())
    }
    fn check_var(&self, n: usize, var: &str, value: &str) -> Result<(), ModelError> {
        match self.nodes[n].variables.get(var) {
            Some(values) if values.iter().any(|v| v == value) => Ok(()),
            _ => Err(ModelError(format!(
                "invalid value {value} for {}.{var}",
                self.nodes[n].id
            ))),
        }
    }
    fn node_index(&self, id: &str) -> Result<usize, ModelError> {
        self.nodes
            .iter()
            .position(|n| n.id == id)
            .ok_or_else(|| ModelError(format!("unknown node {id}")))
    }
    fn matches(&self, state: &State, node: usize, conditions: &[Condition]) -> bool {
        conditions
            .iter()
            .all(|c| state.vars[node].get(&c.var) == Some(&c.equals))
    }
    fn invariant_failure(&self, state: &State) -> Option<String> {
        self.invariants
            .iter()
            .find(|inv| {
                if let Some(var) = &inv.all_equal {
                    let values: Vec<_> = state
                        .vars
                        .iter()
                        .filter_map(|vars| vars.get(var))
                        .filter(|value| inv.ignore_value.as_ref() != Some(*value))
                        .collect();
                    values.iter().skip(1).any(|value| *value != values[0])
                } else if inv.all_nodes {
                    self.nodes.iter().enumerate().all(|(i, node)| {
                        inv.when.iter().all(|c| {
                            node.variables.contains_key(&c.var)
                                && state.vars[i].get(&c.var) == Some(&c.equals)
                        })
                    })
                } else {
                    inv.when.iter().all(|c| {
                        self.nodes.iter().enumerate().any(|(i, node)| {
                            node.variables.contains_key(&c.var)
                                && state.vars[i].get(&c.var) == Some(&c.equals)
                        })
                    })
                }
            })
            .map(|i| i.name.clone())
    }
    fn successors(&self, s: &State) -> Vec<(Action, State)> {
        let mut out = Vec::new();
        for (ni, node) in self.nodes.iter().enumerate() {
            if s.crashed[ni] {
                let mut next = s.clone();
                next.crashed[ni] = false;
                out.push((
                    Action::Restart {
                        node: node.id.clone(),
                    },
                    next,
                ));
                continue;
            }
            for t in &self.transitions {
                if t.node != node.id || !self.matches(s, ni, &t.when) {
                    continue;
                }
                if let Some(kind) = &t.receive {
                    for (mi, message) in s
                        .messages
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| m.to == ni && &m.kind == kind)
                    {
                        let mut next = s.clone();
                        next.messages.remove(mi);
                        apply_set(&mut next, ni, &t.set);
                        out.push((
                            Action::Transition {
                                name: t.name.clone(),
                                node: node.id.clone(),
                            },
                            next,
                        ));
                        let _ = message;
                    }
                } else {
                    let room = t.send.is_none() || s.messages.len() < self.max_messages;
                    if room {
                        let mut next = s.clone();
                        apply_set(&mut next, ni, &t.set);
                        if let Some(m) = &t.send {
                            next.messages.push(Message {
                                from: ni,
                                to: self.node_index(&m.to).expect("validated node"),
                                kind: m.kind.clone(),
                            });
                        }
                        out.push((
                            Action::Transition {
                                name: t.name.clone(),
                                node: node.id.clone(),
                            },
                            next,
                        ));
                    }
                }
            }
            let mut crash = s.clone();
            crash.crashed[ni] = true;
            out.push((
                Action::Crash {
                    node: node.id.clone(),
                },
                crash,
            ));
        }
        for (mi, message) in s.messages.iter().enumerate() {
            let mut lost = s.clone();
            let removed = lost.messages.remove(mi);
            out.push((Action::Lose { message: removed }, lost));
            if s.messages.len() < self.max_messages {
                let mut dup = s.clone();
                dup.messages.push(message.clone());
                out.push((
                    Action::Duplicate {
                        message: message.clone(),
                    },
                    dup,
                ));
            }
        }
        out
    }
    pub fn explore(&self, bounds: Bounds) -> Result<Report, ModelError> {
        self.validate()?;
        if bounds.max_states == 0 {
            return Err(ModelError("max_states must be positive".into()));
        }
        let initial = State {
            vars: self.initial.clone(),
            crashed: vec![false; self.nodes.len()],
            messages: Vec::new(),
        };
        let mut queue = VecDeque::from([(initial.clone(), Vec::<Step>::new())]);
        let mut seen = HashMap::from([(initial, 0usize)]);
        let mut dup = 0;
        let mut truncated = false;
        while let Some((state, trace)) = queue.pop_front() {
            if let Some(invariant) = self.invariant_failure(&state) {
                return Ok(Report {
                    explored: seen.len(),
                    duplicate_states: dup,
                    truncated,
                    counterexample: Some(Counterexample {
                        invariant,
                        depth: trace.len(),
                        trace,
                        failed_state: state,
                    }),
                });
            }
            if trace.len() >= bounds.max_depth {
                if !self.successors(&state).is_empty() {
                    truncated = true;
                }
                continue;
            }
            for (action, next) in self.successors(&state) {
                if seen.contains_key(&next) {
                    dup += 1;
                    continue;
                }
                if seen.len() >= bounds.max_states {
                    truncated = true;
                    continue;
                }
                seen.insert(next.clone(), trace.len() + 1);
                let mut child = trace.clone();
                child.push(Step {
                    action,
                    state: next.clone(),
                });
                queue.push_back((next, child));
            }
        }
        Ok(Report {
            explored: seen.len(),
            duplicate_states: dup,
            truncated,
            counterexample: None,
        })
    }
}
fn apply_set(state: &mut State, node: usize, set: &BTreeMap<String, String>) {
    for (k, v) in set {
        state.vars[node].insert(k.clone(), v.clone());
    }
}
