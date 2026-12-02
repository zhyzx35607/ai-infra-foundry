use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VectorClock {
    epoch: u64,
    members: Vec<String>,
    counters: Vec<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relation {
    Before,
    After,
    Concurrent,
    Incomparable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClockError {
    InvalidMembers,
    DimensionMismatch,
    UnknownMember(String),
    CounterOverflow(String),
    EpochMustAdvance,
}

impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMembers => write!(f, "members must be nonempty, unique, and sorted"),
            Self::DimensionMismatch => write!(f, "member and counter dimensions differ"),
            Self::UnknownMember(member) => write!(f, "unknown member {member}"),
            Self::CounterOverflow(member) => write!(f, "counter overflow for member {member}"),
            Self::EpochMustAdvance => write!(f, "membership epoch must advance"),
        }
    }
}

impl std::error::Error for ClockError {}

impl VectorClock {
    pub fn new(epoch: u64, members: Vec<String>, counters: Vec<u64>) -> Result<Self, ClockError> {
        let clock = Self {
            epoch,
            members,
            counters,
        };
        clock.validate()?;
        Ok(clock)
    }

    pub fn zero(epoch: u64, mut members: Vec<String>) -> Result<Self, ClockError> {
        members.sort();
        let counters = vec![0; members.len()];
        Self::new(epoch, members, counters)
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn members(&self) -> &[String] {
        &self.members
    }
    pub fn counters(&self) -> &[u64] {
        &self.counters
    }

    pub fn validate(&self) -> Result<(), ClockError> {
        if self.members.len() != self.counters.len() {
            return Err(ClockError::DimensionMismatch);
        }
        if self.members.iter().any(String::is_empty)
            || self.members.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(ClockError::InvalidMembers);
        }
        Ok(())
    }

    pub fn increment(&mut self, member: &str) -> Result<(), ClockError> {
        self.validate()?;
        let index = self
            .members
            .binary_search_by(|candidate| candidate.as_str().cmp(member))
            .map_err(|_| ClockError::UnknownMember(member.to_owned()))?;
        self.counters[index] = self.counters[index]
            .checked_add(1)
            .ok_or_else(|| ClockError::CounterOverflow(member.to_owned()))?;
        Ok(())
    }

    pub fn compare(&self, other: &Self) -> Result<Relation, ClockError> {
        self.validate()?;
        other.validate()?;
        if self.epoch != other.epoch || self.members != other.members {
            return Ok(Relation::Incomparable);
        }
        let less = self
            .counters
            .iter()
            .zip(&other.counters)
            .any(|(a, b)| a < b);
        let greater = self
            .counters
            .iter()
            .zip(&other.counters)
            .any(|(a, b)| a > b);
        Ok(match (less, greater) {
            (true, false) => Relation::Before,
            (false, true) => Relation::After,
            (true, true) => Relation::Concurrent,
            (false, false) => Relation::Incomparable,
        })
    }

    pub fn reconfigure(
        &self,
        new_epoch: u64,
        mut new_members: Vec<String>,
    ) -> Result<Self, ClockError> {
        self.validate()?;
        if new_epoch <= self.epoch {
            return Err(ClockError::EpochMustAdvance);
        }
        new_members.sort();
        if new_members.iter().any(String::is_empty)
            || new_members.windows(2).any(|pair| pair[0] == pair[1])
        {
            return Err(ClockError::InvalidMembers);
        }
        let previous: BTreeMap<_, _> = self
            .members
            .iter()
            .cloned()
            .zip(self.counters.iter().copied())
            .collect();
        let counters = new_members
            .iter()
            .map(|member| previous.get(member).copied().unwrap_or(0))
            .collect();
        Self::new(new_epoch, new_members, counters)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub clock: VectorClock,
}

#[derive(Clone, Debug)]
pub struct AnalyzerConfig {
    pub max_events: usize,
    pub max_members: usize,
    pub max_pairs: usize,
}

impl Default for AnalyzerConfig {
    fn default() -> Self {
        Self {
            max_events: 10_000,
            max_members: 128,
            max_pairs: 1_000_000,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EventPair {
    pub left: String,
    pub right: String,
    pub relation: Relation,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub classifications: Vec<EventPair>,
    pub minimal_concurrent_pairs: Vec<EventPair>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AnalysisError {
    TooManyEvents { limit: usize },
    TooManyPairs { limit: usize },
    TooManyMembers { event: String, limit: usize },
    EmptyEventId,
    DuplicateEventId(String),
    InvalidClock { event: String, source: ClockError },
    ConflictingEpochDefinition { epoch: u64 },
}

impl fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyEvents { limit } => write!(f, "event count exceeds limit {limit}"),
            Self::TooManyPairs { limit } => write!(f, "pair count exceeds limit {limit}"),
            Self::TooManyMembers { event, limit } => {
                write!(f, "event {event} exceeds member limit {limit}")
            }
            Self::EmptyEventId => write!(f, "event ID must not be empty"),
            Self::DuplicateEventId(id) => write!(f, "duplicate event ID {id}"),
            Self::InvalidClock { event, source } => {
                write!(f, "event {event} has invalid clock: {source}")
            }
            Self::ConflictingEpochDefinition { epoch } => {
                write!(f, "epoch {epoch} has conflicting member definitions")
            }
        }
    }
}

impl std::error::Error for AnalysisError {}

pub struct Analyzer {
    config: AnalyzerConfig,
}

impl Analyzer {
    pub fn new(config: AnalyzerConfig) -> Self {
        Self { config }
    }

    pub fn analyze(&self, events: &[Event]) -> Result<Report, AnalysisError> {
        if events.len() > self.config.max_events {
            return Err(AnalysisError::TooManyEvents {
                limit: self.config.max_events,
            });
        }
        let pair_count = events.len().saturating_mul(events.len().saturating_sub(1)) / 2;
        if pair_count > self.config.max_pairs {
            return Err(AnalysisError::TooManyPairs {
                limit: self.config.max_pairs,
            });
        }
        let mut ids = BTreeSet::new();
        let mut epochs = BTreeMap::new();
        for event in events {
            if event.id.is_empty() {
                return Err(AnalysisError::EmptyEventId);
            }
            if !ids.insert(event.id.as_str()) {
                return Err(AnalysisError::DuplicateEventId(event.id.clone()));
            }
            event
                .clock
                .validate()
                .map_err(|source| AnalysisError::InvalidClock {
                    event: event.id.clone(),
                    source,
                })?;
            if event.clock.members.len() > self.config.max_members {
                return Err(AnalysisError::TooManyMembers {
                    event: event.id.clone(),
                    limit: self.config.max_members,
                });
            }
            if let Some(previous) = epochs.insert(event.clock.epoch, &event.clock.members) {
                if previous != &event.clock.members {
                    return Err(AnalysisError::ConflictingEpochDefinition {
                        epoch: event.clock.epoch,
                    });
                }
            }
        }
        let mut ordered: Vec<_> = events.iter().collect();
        ordered.sort_by(|a, b| a.id.cmp(&b.id));
        let mut classifications = Vec::with_capacity(pair_count);
        for left_index in 0..ordered.len() {
            for right_index in left_index + 1..ordered.len() {
                let left = ordered[left_index];
                let right = ordered[right_index];
                let relation = left.clock.compare(&right.clock).map_err(|source| {
                    AnalysisError::InvalidClock {
                        event: left.id.clone(),
                        source,
                    }
                })?;
                classifications.push(EventPair {
                    left: left.id.clone(),
                    right: right.id.clone(),
                    relation,
                });
            }
        }
        let minimal_concurrent_pairs = classifications
            .iter()
            .filter(|pair| pair.relation == Relation::Concurrent)
            .cloned()
            .collect();
        Ok(Report {
            classifications,
            minimal_concurrent_pairs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(epoch: u64, members: &[&str], values: &[u64]) -> VectorClock {
        VectorClock::new(
            epoch,
            members.iter().map(|member| (*member).to_owned()).collect(),
            values.to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn compares_causality_concurrency_and_epoch_boundaries() {
        let base = clock(1, &["a", "b"], &[1, 0]);
        assert_eq!(
            base.compare(&clock(1, &["a", "b"], &[2, 0])).unwrap(),
            Relation::Before
        );
        assert_eq!(
            base.compare(&clock(1, &["a", "b"], &[0, 1])).unwrap(),
            Relation::Concurrent
        );
        assert_eq!(
            base.compare(&clock(2, &["a", "b", "c"], &[1, 0, 0]))
                .unwrap(),
            Relation::Incomparable
        );
    }

    #[test]
    fn updates_are_checked_and_reconfiguration_preserves_only_retained_dimensions() {
        let mut initial = clock(3, &["a", "b"], &[u64::MAX, 4]);
        assert_eq!(
            initial.increment("a"),
            Err(ClockError::CounterOverflow("a".to_owned()))
        );
        assert_eq!(initial.counters(), &[u64::MAX, 4]);
        assert_eq!(
            initial.increment("missing"),
            Err(ClockError::UnknownMember("missing".to_owned()))
        );
        let next = initial
            .reconfigure(4, vec!["b".into(), "c".into()])
            .unwrap();
        assert_eq!(next.counters(), &[4, 0]);
    }

    #[test]
    fn report_is_stable_and_marks_incomparable_epoch_events() {
        let events = vec![
            Event {
                id: "b".into(),
                clock: clock(1, &["a", "b"], &[0, 1]),
            },
            Event {
                id: "a".into(),
                clock: clock(1, &["a", "b"], &[1, 0]),
            },
            Event {
                id: "c".into(),
                clock: clock(2, &["a", "b", "c"], &[1, 0, 0]),
            },
        ];
        let analyzer = Analyzer::new(AnalyzerConfig::default());
        let first = analyzer.analyze(&events).unwrap();
        assert_eq!(first, analyzer.analyze(&events).unwrap());
        assert_eq!(first.classifications[0].relation, Relation::Concurrent);
        assert_eq!(first.minimal_concurrent_pairs.len(), 1);
        assert!(first
            .classifications
            .iter()
            .any(|pair| pair.relation == Relation::Incomparable));
    }
}
