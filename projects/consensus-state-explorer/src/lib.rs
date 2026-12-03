use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Model {
    pub nodes: Vec<NodeSpec>,
    pub initial: Vec<std::collections::BTreeMap<String, String>>,
    pub transitions: Vec<Transition>,
    pub invariants: Vec<Invariant>,
    #[serde(default = "default_message_bound")]
    pub max_messages: usize,
    #[serde(default)]
    pub faults: Faults,
}

fn default_message_bound() -> usize {
    8
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Faults {
    #[serde(default = "enabled_by_default")]
    pub loss: bool,
    #[serde(default = "enabled_by_default")]
    pub duplication: bool,
    #[serde(default = "enabled_by_default")]
    pub reordering: bool,
    #[serde(default = "enabled_by_default")]
    pub crash_restart: bool,
}

impl Default for Faults {
    fn default() -> Self {
        Self {
            loss: true,
            duplication: true,
            reordering: true,
            crash_restart: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeSpec {
    pub id: String,
    pub variables: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Transition {
    pub name: String,
    pub node: String,
    #[serde(default)]
    pub when: Vec<Condition>,
    #[serde(default)]
    pub set: std::collections::BTreeMap<String, String>,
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
    pub vars: Vec<std::collections::BTreeMap<String, String>>,
    pub crashed: Vec<bool>,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Transition {
        name: String,
        node: String,
    },
    Deliver {
        name: String,
        node: String,
        message_index: usize,
        message: Message,
    },
    Lose {
        message_index: usize,
        message: Message,
    },
    Duplicate {
        message_index: usize,
        message: Message,
    },
    Reorder {
        message_index: usize,
        left: Message,
        right: Message,
    },
    Crash {
        node: String,
    },
    Restart {
        node: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Step {
    pub action: Action,
    pub state: State,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counterexample {
    pub invariant: String,
    pub location: Vec<String>,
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

        let mut node_ids = std::collections::HashSet::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if node.id.is_empty() || !node_ids.insert(&node.id) {
                return Err(ModelError(format!(
                    "node ids must be non-empty and unique (found {})",
                    node.id
                )));
            }

            for (var, values) in &node.variables {
                let unique_values: std::collections::HashSet<_> = values.iter().collect();
                if var.is_empty()
                    || values.is_empty()
                    || unique_values.len() != values.len()
                    || values.iter().any(String::is_empty)
                {
                    return Err(ModelError(format!(
                        "{}.{var} must have non-empty, unique domain values",
                        node.id
                    )));
                }
                if !self.initial[index]
                    .get(var)
                    .is_some_and(|value| values.contains(value))
                {
                    return Err(ModelError(format!(
                        "invalid or missing initial value for {}.{var}",
                        node.id
                    )));
                }
            }
            if self.initial[index].len() != node.variables.len()
                || self.initial[index]
                    .keys()
                    .any(|var| !node.variables.contains_key(var))
            {
                return Err(ModelError(format!(
                    "unknown initial variable on {}",
                    node.id
                )));
            }
        }

        let mut transition_names = std::collections::HashSet::new();
        for transition in &self.transitions {
            if transition.name.is_empty() || !transition_names.insert(&transition.name) {
                return Err(ModelError(format!(
                    "transition names must be non-empty and unique (found {})",
                    transition.name
                )));
            }
            let node = self.node_index(&transition.node)?;
            for condition in &transition.when {
                self.check_var(node, &condition.var, &condition.equals)?;
            }
            for (var, value) in &transition.set {
                self.check_var(node, var, value)?;
            }
            if let Some(message) = &transition.send {
                self.node_index(&message.to)?;
                if message.kind.is_empty() {
                    return Err(ModelError(format!(
                        "transition {} has an empty message kind",
                        transition.name
                    )));
                }
            }
            if transition.receive.as_ref().is_some_and(String::is_empty) {
                return Err(ModelError(format!(
                    "transition {} has an empty receive kind",
                    transition.name
                )));
            }
            if transition.receive.is_some() && transition.send.is_some() {
                return Err(ModelError(format!(
                    "{} cannot send and receive in one transition",
                    transition.name
                )));
            }
        }

        let mut invariant_names = std::collections::HashSet::new();
        for invariant in &self.invariants {
            if invariant.name.is_empty() || !invariant_names.insert(&invariant.name) {
                return Err(ModelError(format!(
                    "invariant names must be non-empty and unique (found {})",
                    invariant.name
                )));
            }
            if invariant.all_equal.is_some() && !invariant.when.is_empty() {
                return Err(ModelError(format!(
                    "invariant {} cannot combine all_equal and when",
                    invariant.name
                )));
            }
            if invariant.all_equal.is_some() && invariant.all_nodes {
                return Err(ModelError(format!(
                    "invariant {} cannot combine all_equal and all_nodes",
                    invariant.name
                )));
            }
            if let Some(var) = &invariant.all_equal {
                if self
                    .nodes
                    .iter()
                    .any(|node| !node.variables.contains_key(var))
                {
                    return Err(ModelError(format!(
                        "all_equal variable {var} must exist on every node"
                    )));
                }
                if let Some(ignore) = &invariant.ignore_value {
                    for node in &self.nodes {
                        if !node.variables[var].contains(ignore) {
                            return Err(ModelError(format!(
                                "ignore_value {ignore} is not in {}.{var}",
                                node.id
                            )));
                        }
                    }
                }
            } else {
                if invariant.when.is_empty() {
                    return Err(ModelError(format!(
                        "invariant {} needs a predicate",
                        invariant.name
                    )));
                }
                for condition in &invariant.when {
                    let applicable_nodes: Vec<_> = self
                        .nodes
                        .iter()
                        .filter(|node| {
                            node.variables
                                .get(&condition.var)
                                .is_some_and(|values| values.contains(&condition.equals))
                        })
                        .collect();
                    if invariant.all_nodes {
                        if applicable_nodes.len() != self.nodes.len() {
                            return Err(ModelError(format!(
                                "all_nodes condition {}={} in invariant {} must apply to every node",
                                condition.var, condition.equals, invariant.name
                            )));
                        }
                    } else if applicable_nodes.is_empty() {
                        return Err(ModelError(format!(
                            "unknown or invalid invariant condition {}={}",
                            condition.var, condition.equals
                        )));
                    }
                }
            }
            if invariant.all_equal.is_none() && invariant.ignore_value.is_some() {
                return Err(ModelError(format!(
                    "invariant {} uses ignore_value without all_equal",
                    invariant.name
                )));
            }
        }
        Ok(())
    }

    fn check_var(&self, node: usize, var: &str, value: &str) -> Result<(), ModelError> {
        match self.nodes[node].variables.get(var) {
            Some(values) if values.iter().any(|candidate| candidate == value) => Ok(()),
            _ => Err(ModelError(format!(
                "invalid value {value} for {}.{var}",
                self.nodes[node].id
            ))),
        }
    }

    fn node_index(&self, id: &str) -> Result<usize, ModelError> {
        self.nodes
            .iter()
            .position(|node| node.id == id)
            .ok_or_else(|| ModelError(format!("unknown node {id}")))
    }

    fn matches(&self, state: &State, node: usize, conditions: &[Condition]) -> bool {
        conditions
            .iter()
            .all(|condition| state.vars[node].get(&condition.var) == Some(&condition.equals))
    }

    fn condition_matches(&self, state: &State, node: usize, condition: &Condition) -> bool {
        state.vars[node].get(&condition.var) == Some(&condition.equals)
    }

    fn invariant_failure(&self, state: &State) -> Option<(String, Vec<String>)> {
        for invariant in &self.invariants {
            if let Some(var) = &invariant.all_equal {
                let active: Vec<_> = state
                    .vars
                    .iter()
                    .enumerate()
                    .filter_map(|(index, vars)| {
                        let value = vars.get(var)?;
                        (invariant.ignore_value.as_ref() != Some(value)).then_some((index, value))
                    })
                    .collect();
                if let Some((first, first_value)) = active.first() {
                    if let Some((other, _)) = active
                        .iter()
                        .skip(1)
                        .find(|(_, value)| *value != *first_value)
                    {
                        return Some((
                            invariant.name.clone(),
                            vec![self.nodes[*first].id.clone(), self.nodes[*other].id.clone()],
                        ));
                    }
                }
                continue;
            }

            let matches: Vec<Vec<usize>> = invariant
                .when
                .iter()
                .map(|condition| {
                    self.nodes
                        .iter()
                        .enumerate()
                        .filter_map(|(index, _)| {
                            self.condition_matches(state, index, condition)
                                .then_some(index)
                        })
                        .collect()
                })
                .collect();
            let failed = if invariant.all_nodes {
                matches.iter().all(|nodes| nodes.len() == self.nodes.len())
            } else {
                matches.iter().all(|nodes| !nodes.is_empty())
            };
            if failed {
                let locations: std::collections::BTreeSet<_> = if invariant.all_nodes {
                    (0..self.nodes.len()).collect()
                } else {
                    matches.into_iter().flatten().collect()
                };
                return Some((
                    invariant.name.clone(),
                    locations
                        .into_iter()
                        .map(|index| self.nodes[index].id.clone())
                        .collect(),
                ));
            }
        }
        None
    }

    fn successors(&self, state: &State) -> Vec<(Action, State)> {
        let mut out = Vec::new();
        for (node_index, node) in self.nodes.iter().enumerate() {
            if state.crashed[node_index] {
                let mut next = state.clone();
                next.crashed[node_index] = false;
                out.push((
                    Action::Restart {
                        node: node.id.clone(),
                    },
                    next,
                ));
                continue;
            }

            for transition in &self.transitions {
                if transition.node != node.id || !self.matches(state, node_index, &transition.when)
                {
                    continue;
                }
                if let Some(kind) = &transition.receive {
                    if let Some(message) = state
                        .messages
                        .first()
                        .filter(|message| message.to == node_index && &message.kind == kind)
                    {
                        let message_index = 0;
                        let mut next = state.clone();
                        next.messages.remove(message_index);
                        apply_set(&mut next, node_index, &transition.set);
                        out.push((
                            Action::Deliver {
                                name: transition.name.clone(),
                                node: node.id.clone(),
                                message_index,
                                message: message.clone(),
                            },
                            next,
                        ));
                    }
                } else if match transition.send.as_ref() {
                    None => true,
                    Some(_) => state.messages.len() < self.max_messages,
                } {
                    let mut next = state.clone();
                    apply_set(&mut next, node_index, &transition.set);
                    if let Some(template) = &transition.send {
                        next.messages.push(Message {
                            from: node_index,
                            to: self.node_index(&template.to).expect("validated node"),
                            kind: template.kind.clone(),
                        });
                    }
                    out.push((
                        Action::Transition {
                            name: transition.name.clone(),
                            node: node.id.clone(),
                        },
                        next,
                    ));
                }
            }

            if self.faults.crash_restart {
                let mut next = state.clone();
                next.crashed[node_index] = true;
                out.push((
                    Action::Crash {
                        node: node.id.clone(),
                    },
                    next,
                ));
            }
        }

        if self.faults.loss {
            for (message_index, message) in state.messages.iter().enumerate() {
                let mut next = state.clone();
                next.messages.remove(message_index);
                out.push((
                    Action::Lose {
                        message_index,
                        message: message.clone(),
                    },
                    next,
                ));
            }
        }
        if self.faults.duplication && state.messages.len() < self.max_messages {
            for (message_index, message) in state.messages.iter().enumerate() {
                let mut next = state.clone();
                next.messages.push(message.clone());
                out.push((
                    Action::Duplicate {
                        message_index,
                        message: message.clone(),
                    },
                    next,
                ));
            }
        }
        if self.faults.reordering {
            for message_index in 0..state.messages.len().saturating_sub(1) {
                let left = &state.messages[message_index];
                let right = &state.messages[message_index + 1];
                if left == right {
                    continue;
                }
                let mut next = state.clone();
                next.messages.swap(message_index, message_index + 1);
                out.push((
                    Action::Reorder {
                        message_index,
                        left: left.clone(),
                        right: right.clone(),
                    },
                    next,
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
        let mut arena = vec![SearchNode {
            state: initial.clone(),
            parent: None,
            depth: 0,
        }];
        let mut buckets = HashMap::<u64, Vec<usize>>::new();
        buckets.entry(state_hash(&initial)).or_default().push(0);
        let mut queue = VecDeque::from([0usize]);
        let mut duplicate_states = 0usize;
        let mut truncated = false;

        while let Some(index) = queue.pop_front() {
            let state = &arena[index].state;
            if let Some((invariant, location)) = self.invariant_failure(state) {
                return Ok(Report {
                    explored: arena.len(),
                    duplicate_states,
                    truncated,
                    counterexample: Some(Counterexample {
                        invariant,
                        location,
                        depth: arena[index].depth,
                        trace: trace_to(index, &arena),
                        failed_state: state.clone(),
                    }),
                });
            }

            let successors = self.successors(state);
            if arena[index].depth >= bounds.max_depth {
                if successors
                    .iter()
                    .any(|(_, next)| find_state(next, &buckets, &arena).is_none())
                {
                    truncated = true;
                }
                continue;
            }

            for (action, next) in successors {
                if find_state(&next, &buckets, &arena).is_some() {
                    duplicate_states += 1;
                    continue;
                }
                if arena.len() >= bounds.max_states {
                    truncated = true;
                    continue;
                }
                let next_index = arena.len();
                let depth = arena[index].depth + 1;
                buckets
                    .entry(state_hash(&next))
                    .or_default()
                    .push(next_index);
                arena.push(SearchNode {
                    state: next,
                    parent: Some((index, action)),
                    depth,
                });
                queue.push_back(next_index);
            }
        }

        Ok(Report {
            explored: arena.len(),
            duplicate_states,
            truncated,
            counterexample: None,
        })
    }
}

struct SearchNode {
    state: State,
    parent: Option<(usize, Action)>,
    depth: usize,
}

fn state_hash(state: &State) -> u64 {
    let mut hasher = DefaultHasher::new();
    state.hash(&mut hasher);
    hasher.finish()
}

fn find_state(
    state: &State,
    buckets: &HashMap<u64, Vec<usize>>,
    arena: &[SearchNode],
) -> Option<usize> {
    buckets.get(&state_hash(state)).and_then(|candidates| {
        candidates
            .iter()
            .copied()
            .find(|index| arena[*index].state == *state)
    })
}

fn trace_to(index: usize, arena: &[SearchNode]) -> Vec<Step> {
    let mut trace = Vec::with_capacity(arena[index].depth);
    let mut current = index;
    while let Some((parent, action)) = &arena[current].parent {
        trace.push(Step {
            action: action.clone(),
            state: arena[current].state.clone(),
        });
        current = *parent;
    }
    trace.reverse();
    trace
}

fn apply_set(state: &mut State, node: usize, set: &std::collections::BTreeMap<String, String>) {
    for (key, value) in set {
        state.vars[node].insert(key.clone(), value.clone());
    }
}
