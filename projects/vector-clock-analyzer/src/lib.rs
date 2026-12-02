use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const DEFAULT_MAX_NODES: usize = 256;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct VectorClock(BTreeMap<String, u64>);

impl<'de> Deserialize<'de> for VectorClock {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let components = BTreeMap::<String, u64>::deserialize(deserializer)?;
        Self::new(components, DEFAULT_MAX_NODES).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClockError {
    EmptyNode,
    InvalidNode(String),
    TooManyNodes { limit: usize },
    CounterOverflow,
}

impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyNode => write!(f, "node identifier must not be empty"),
            Self::InvalidNode(node) => write!(f, "invalid node identifier {node:?}"),
            Self::TooManyNodes { limit } => write!(f, "clock exceeds node limit {limit}"),
            Self::CounterOverflow => write!(f, "vector clock counter overflow"),
        }
    }
}

impl std::error::Error for ClockError {}

impl VectorClock {
    pub fn new(
        components: impl IntoIterator<Item = (String, u64)>,
        max_nodes: usize,
    ) -> Result<Self, ClockError> {
        let mut values = BTreeMap::new();
        for (node, value) in components {
            validate_node(&node)?;
            if value > 0 {
                values.insert(node, value);
            }
        }
        if values.len() > max_nodes {
            return Err(ClockError::TooManyNodes { limit: max_nodes });
        }
        Ok(Self(values))
    }

    pub fn get(&self, node: &str) -> u64 {
        self.0.get(node).copied().unwrap_or(0)
    }
    pub fn components(&self) -> &BTreeMap<String, u64> {
        &self.0
    }

    pub fn increment(&mut self, node: &str, max_nodes: usize) -> Result<(), ClockError> {
        validate_node(node)?;
        if !self.0.contains_key(node) && self.0.len() >= max_nodes {
            return Err(ClockError::TooManyNodes { limit: max_nodes });
        }
        let next = self
            .get(node)
            .checked_add(1)
            .ok_or(ClockError::CounterOverflow)?;
        self.0.insert(node.to_owned(), next);
        Ok(())
    }

    pub fn merge(&self, other: &Self, max_nodes: usize) -> Result<Self, ClockError> {
        let nodes: BTreeSet<_> = self.0.keys().chain(other.0.keys()).cloned().collect();
        if nodes.len() > max_nodes {
            return Err(ClockError::TooManyNodes { limit: max_nodes });
        }
        Ok(Self(
            nodes
                .into_iter()
                .filter_map(|node| {
                    let value = self.get(&node).max(other.get(&node));
                    (value > 0).then_some((node, value))
                })
                .collect(),
        ))
    }

    pub fn relation(&self, other: &Self) -> Relation {
        let nodes: BTreeSet<_> = self.0.keys().chain(other.0.keys()).collect();
        let less = nodes.iter().any(|node| self.get(node) < other.get(node));
        let greater = nodes.iter().any(|node| self.get(node) > other.get(node));
        match (less, greater) {
            (false, false) => Relation::Equal,
            (true, false) => Relation::Before,
            (false, true) => Relation::After,
            (true, true) => Relation::Concurrent,
        }
    }
}

fn validate_node(node: &str) -> Result<(), ClockError> {
    if node.is_empty() {
        return Err(ClockError::EmptyNode);
    }
    if node.chars().any(char::is_control) {
        return Err(ClockError::InvalidNode(node.to_owned()));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    Before,
    After,
    Equal,
    Concurrent,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Event {
    pub id: String,
    pub node: String,
    pub clock: VectorClock,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct EventAnalysis {
    pub id: String,
    pub causal_predecessors: Vec<String>,
    pub concurrent: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ConflictGroup {
    pub id: String,
    pub events: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Analysis {
    pub events: Vec<EventAnalysis>,
    pub conflicts: Vec<ConflictGroup>,
}

pub fn analyze(events: &[Event]) -> Analysis {
    let mut rows = Vec::with_capacity(events.len());
    let mut edges = BTreeSet::new();
    for (index, event) in events.iter().enumerate() {
        let mut predecessors = Vec::new();
        let mut concurrent = Vec::new();
        for (other_index, other) in events.iter().enumerate() {
            if other_index == index {
                continue;
            }
            match other.clock.relation(&event.clock) {
                Relation::Before => {
                    predecessors.push(other.id.clone());
                }
                Relation::Concurrent => {
                    concurrent.push(other.id.clone());
                    edges.insert(ordered_pair(&other.id, &event.id));
                }
                Relation::After | Relation::Equal => {}
            }
        }
        predecessors.sort();
        concurrent.sort();
        rows.push(EventAnalysis {
            id: event.id.clone(),
            causal_predecessors: predecessors,
            concurrent,
        });
    }
    let conflicts = edges
        .into_iter()
        .map(|(left, right)| {
            let events = vec![left, right];
            let id = stable_group_id(&events);
            ConflictGroup { id, events }
        })
        .collect();
    Analysis {
        events: rows,
        conflicts,
    }
}

fn ordered_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
}

fn stable_group_id(events: &[String]) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for event in events {
        for byte in event
            .as_bytes()
            .iter()
            .copied()
            .chain(std::iter::once(0xff))
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    format!("conflict-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(values: &[(&str, u64)]) -> VectorClock {
        VectorClock::new(
            values
                .iter()
                .map(|(node, value)| ((*node).to_owned(), *value)),
            8,
        )
        .unwrap()
    }

    #[test]
    fn clock_operations_preserve_sparse_canonical_components_and_order() {
        let mut left = clock(&[("a", 1), ("zero", 0)]);
        assert_eq!(serde_json::to_string(&left).unwrap(), r#"{"a":1}"#);
        left.increment("a", 2).unwrap();
        assert_eq!(left.relation(&clock(&[("a", 1)])), Relation::After);
        assert_eq!(
            clock(&[("a", 1)])
                .merge(&clock(&[("b", 2)]), 2)
                .unwrap()
                .components()
                .keys()
                .cloned()
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert_eq!(
            clock(&[("a", 1)]).relation(&clock(&[("b", 1)])),
            Relation::Concurrent
        );
        let mut maximum = clock(&[("a", u64::MAX)]);
        assert_eq!(maximum.increment("a", 1), Err(ClockError::CounterOverflow));
        assert_eq!(maximum.get("a"), u64::MAX);
    }

    #[test]
    fn analysis_reports_predecessors_and_stable_concurrent_group() {
        let events = vec![
            Event {
                id: "a".into(),
                node: "n1".into(),
                clock: clock(&[("n1", 1)]),
            },
            Event {
                id: "b".into(),
                node: "n2".into(),
                clock: clock(&[("n2", 1)]),
            },
            Event {
                id: "c".into(),
                node: "n1".into(),
                clock: clock(&[("n1", 2), ("n2", 1)]),
            },
        ];
        let output = analyze(&events);
        assert_eq!(output.events[2].causal_predecessors, vec!["a", "b"]);
        assert_eq!(output.events[1].concurrent, vec!["a"]);
        assert_eq!(output.conflicts.len(), 1);
        assert_eq!(output.conflicts[0].events, vec!["a", "b"]);
        assert_eq!(output, analyze(&events));
    }
}
