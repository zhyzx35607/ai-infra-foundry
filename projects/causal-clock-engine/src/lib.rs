use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub type PhysicalTimeSource = Arc<dyn Fn() -> u64 + Send + Sync>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Timestamp {
    pub physical_ms: u64,
    pub logical: u64,
    pub node: u64,
}

impl Ord for Timestamp {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.physical_ms, self.logical, self.node).cmp(&(
            other.physical_ms,
            other.logical,
            other.node,
        ))
    }
}

impl PartialOrd for Timestamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ClockError {
    LogicalOverflow,
}

impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LogicalOverflow => write!(f, "logical clock component overflow"),
        }
    }
}

impl std::error::Error for ClockError {}

pub struct HybridClock {
    node: u64,
    last: Timestamp,
    now: PhysicalTimeSource,
}

impl HybridClock {
    pub fn new(node: u64) -> Self {
        Self::with_source(node, Arc::new(system_time_ms))
    }

    pub fn with_source(node: u64, now: PhysicalTimeSource) -> Self {
        Self {
            node,
            last: Timestamp {
                physical_ms: 0,
                logical: 0,
                node,
            },
            now,
        }
    }

    pub fn last(&self) -> Timestamp {
        self.last
    }

    pub fn tick(&mut self) -> Result<Timestamp, ClockError> {
        let physical = (self.now)();
        self.last = if physical > self.last.physical_ms {
            Timestamp {
                physical_ms: physical,
                logical: 0,
                node: self.node,
            }
        } else {
            Timestamp {
                physical_ms: self.last.physical_ms,
                logical: self
                    .last
                    .logical
                    .checked_add(1)
                    .ok_or(ClockError::LogicalOverflow)?,
                node: self.node,
            }
        };
        Ok(self.last)
    }

    pub fn observe(&mut self, remote: Timestamp) -> Result<Timestamp, ClockError> {
        let physical = (self.now)();
        let max_physical = physical.max(self.last.physical_ms).max(remote.physical_ms);
        let logical =
            if max_physical == self.last.physical_ms && max_physical == remote.physical_ms {
                self.last.logical.max(remote.logical).checked_add(1)
            } else if max_physical == self.last.physical_ms {
                self.last.logical.checked_add(1)
            } else if max_physical == remote.physical_ms {
                remote.logical.checked_add(1)
            } else {
                Some(0)
            }
            .ok_or(ClockError::LogicalOverflow)?;
        self.last = Timestamp {
            physical_ms: max_physical,
            logical,
            node: self.node,
        };
        Ok(self.last)
    }
}

pub fn relation(a: Timestamp, b: Timestamp) -> &'static str {
    if a == b {
        "equal"
    } else if a.physical_ms == b.physical_ms && a.logical == b.logical {
        "concurrent"
    } else if a < b {
        "before"
    } else {
        "after"
    }
}

fn system_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn source(value: Arc<Mutex<u64>>) -> PhysicalTimeSource {
        Arc::new(move || *value.lock().unwrap())
    }

    #[test]
    fn tick_is_monotonic_under_regression_and_observation_merges_remote() {
        let time = Arc::new(Mutex::new(10));
        let mut clock = HybridClock::with_source(1, source(time.clone()));
        let first = clock.tick().unwrap();
        *time.lock().unwrap() = 4;
        let second = clock.tick().unwrap();
        assert!(first < second);
        let merged = clock
            .observe(Timestamp {
                physical_ms: 12,
                logical: 4,
                node: 2,
            })
            .unwrap();
        assert_eq!(
            merged,
            Timestamp {
                physical_ms: 12,
                logical: 5,
                node: 1
            }
        );
    }

    #[test]
    fn logical_overflow_is_reported_without_wrapping() {
        let mut clock = HybridClock {
            node: 1,
            last: Timestamp {
                physical_ms: 5,
                logical: u64::MAX,
                node: 1,
            },
            now: Arc::new(|| 5),
        };
        assert_eq!(clock.tick(), Err(ClockError::LogicalOverflow));
        assert_eq!(clock.last().logical, u64::MAX);
    }
}
