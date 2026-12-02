use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const DEFAULT_MAX_NODES: usize = 256;
pub const DEFAULT_MAX_NODE_ID_BYTES: usize = 256;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct VectorClock(BTreeMap<String, u64>);
impl VectorClock {
    pub fn from_json_with_limit(input: &str, max_nodes: usize) -> Result<Self, String> {
        let values: BTreeMap<String, u64> =
            serde_json::from_str(input).map_err(|e| e.to_string())?;
        Self::new(values, max_nodes).map_err(|e| e.to_string())
    }
}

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
    NodeIdTooLong { limit: usize },
    CounterOverflow,
}
impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyNode => write!(f, "node identifier must not be empty"),
            Self::InvalidNode(node) => write!(f, "invalid node identifier {node:?}"),
            Self::TooManyNodes { limit } => write!(f, "clock exceeds node limit {limit}"),
            Self::NodeIdTooLong { limit } => {
                write!(f, "node identifier exceeds byte limit {limit}")
            }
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
            validate_node(&node, DEFAULT_MAX_NODE_ID_BYTES)?;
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
        validate_node(node, DEFAULT_MAX_NODE_ID_BYTES)?;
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
fn validate_node(node: &str, max_bytes: usize) -> Result<(), ClockError> {
    if node.is_empty() {
        return Err(ClockError::EmptyNode);
    }
    if node.chars().any(char::is_control) {
        return Err(ClockError::InvalidNode(node.to_owned()));
    }
    if node.len() > max_bytes {
        return Err(ClockError::NodeIdTooLong { limit: max_bytes });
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
    #[serde(default)]
    pub operation: Option<Operation>,
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Read,
    Write,
    Delete,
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
    pub resource: String,
    pub events: Vec<String>,
    pub sources: Vec<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Analysis {
    pub events: Vec<EventAnalysis>,
    pub conflicts: Vec<ConflictGroup>,
    pub frontier: Vec<String>,
    pub causal_chains: Vec<Vec<String>>,
    pub pairs: Vec<PairAnalysis>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PairAnalysis {
    pub left: String,
    pub right: String,
    pub relation: Relation,
    pub merged_clock: VectorClock,
    pub conflict: bool,
}
pub fn analyze(events: &[Event]) -> Analysis {
    let mut rows = Vec::with_capacity(events.len());
    let mut conflicts = BTreeMap::<(String, String, String), BTreeSet<String>>::new();
    let mut pairs = Vec::new();
    for (i, event) in events.iter().enumerate() {
        let (mut predecessors, mut concurrent) = (Vec::new(), Vec::new());
        for (j, other) in events.iter().enumerate() {
            if i == j {
                continue;
            }
            match other.clock.relation(&event.clock) {
                Relation::Before => predecessors.push(other.id.clone()),
                Relation::Concurrent => {
                    concurrent.push(other.id.clone());
                    if conflicting(other, event) {
                        let resource = other.resource.as_ref().unwrap().clone();
                        let (left, right) = ordered_pair(&other.id, &event.id);
                        let entry = conflicts.entry((resource, left, right)).or_default();
                        if let Some(source) = &other.source {
                            entry.insert(source.clone());
                        }
                        if let Some(source) = &event.source {
                            entry.insert(source.clone());
                        }
                    }
                }
                _ => {}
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
    for i in 0..events.len() {
        for j in (i + 1)..events.len() {
            let left = &events[i];
            let right = &events[j];
            pairs.push(PairAnalysis {
                left: left.id.clone(),
                right: right.id.clone(),
                relation: left.clock.relation(&right.clock),
                merged_clock: left
                    .clock
                    .merge(&right.clock, usize::MAX)
                    .expect("union is bounded by input clocks"),
                conflict: conflicting(left, right)
                    && left.clock.relation(&right.clock) == Relation::Concurrent,
            });
        }
    }
    let conflicts = conflicts
        .into_iter()
        .map(|((resource, left, right), sources)| {
            let events = vec![left, right];
            let id = stable_group_id(&events);
            ConflictGroup {
                id,
                resource,
                events,
                sources: sources.into_iter().collect(),
            }
        })
        .collect();
    let frontier: Vec<String> = events
        .iter()
        .filter(|event| {
            !events.iter().any(|other| {
                other.id != event.id && event.clock.relation(&other.clock) == Relation::Before
            })
        })
        .map(|event| event.id.clone())
        .collect();
    let mut ordered: Vec<_> = events.iter().collect();
    ordered.sort_by(|a, b| match a.clock.relation(&b.clock) {
        Relation::Before => std::cmp::Ordering::Less,
        Relation::After => std::cmp::Ordering::Greater,
        _ => a.id.cmp(&b.id),
    });
    // A deterministic longest predecessor chain summarizes the stream's causal depth.
    let mut chains: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for event in ordered {
        let best = events
            .iter()
            .filter(|other| other.clock.relation(&event.clock) == Relation::Before)
            .filter_map(|other| chains.get(&other.id))
            .max_by(|a, b| a.len().cmp(&b.len()).then_with(|| b.cmp(a)))
            .cloned()
            .unwrap_or_default();
        let mut chain = best;
        chain.push(event.id.clone());
        chains.insert(event.id.clone(), chain);
    }
    let causal_chains = chains
        .values()
        .filter(|chain| frontier.iter().any(|id| id == chain.last().unwrap()))
        .cloned()
        .collect();
    Analysis {
        events: rows,
        conflicts,
        frontier,
        causal_chains,
        pairs,
    }
}
fn conflicting(a: &Event, b: &Event) -> bool {
    if a.resource.is_none() || a.resource != b.resource {
        return false;
    }
    matches!(
        (&a.operation, &b.operation),
        (
            Some(Operation::Write | Operation::Delete),
            Some(Operation::Write | Operation::Delete)
        )
    )
}
fn ordered_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.into(), b.into())
    } else {
        (b.into(), a.into())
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
            hash = hash.wrapping_mul(0x100000001b3)
        }
    }
    format!("conflict-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(
        id: &str,
        node: &str,
        clock: &[(&str, u64)],
        op: Option<Operation>,
        resource: Option<&str>,
    ) -> Event {
        Event {
            id: id.into(),
            node: node.into(),
            clock: VectorClock::new(clock.iter().map(|(n, v)| (n.to_string(), *v)), 8).unwrap(),
            operation: op,
            resource: resource.map(str::to_owned),
            source: Some(format!("trace:{id}")),
        }
    }
    #[test]
    fn partial_order_and_write_conflicts_are_attributed() {
        let events = vec![
            event("a", "a", &[("a", 1)], Some(Operation::Write), Some("doc")),
            event("b", "b", &[("b", 1)], Some(Operation::Write), Some("doc")),
            event(
                "c",
                "a",
                &[("a", 2), ("b", 1)],
                Some(Operation::Read),
                Some("doc"),
            ),
        ];
        let result = analyze(&events);
        assert_eq!(result.events[2].causal_predecessors, vec!["a", "b"]);
        assert_eq!(result.events[0].concurrent, vec!["b"]);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].sources, vec!["trace:a", "trace:b"]);
    }
    #[test]
    fn participant_limits_and_invalid_identifiers_are_enforced() {
        assert!(matches!(
            VectorClock::new(vec![("a".into(), 1), ("b".into(), 1)], 1),
            Err(ClockError::TooManyNodes { limit: 1 })
        ));
        assert!(matches!(
            VectorClock::new(vec![("\n".into(), 1)], 2),
            Err(ClockError::InvalidNode(_))
        ));
        assert!(VectorClock::from_json_with_limit(r#"{"a":1,"b":1}"#, 1).is_err());
    }
    #[test]
    fn pair_summary_classifies_concurrency_and_merges_clocks() {
        let left = event(
            "left",
            "a",
            &[("a", 1)],
            Some(Operation::Write),
            Some("doc"),
        );
        let right = event(
            "right",
            "b",
            &[("b", 2)],
            Some(Operation::Write),
            Some("doc"),
        );
        let pair = &analyze(&[left, right]).pairs[0];
        assert_eq!(pair.relation, Relation::Concurrent);
        assert!(pair.conflict);
        assert_eq!(pair.merged_clock.get("a"), 1);
        assert_eq!(pair.merged_clock.get("b"), 2);
    }
}
