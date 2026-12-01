use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Trace {
    pub version: u32,
    pub events: Vec<Event>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Event {
    Allocate {
        id: String,
        bytes: u64,
        #[serde(default = "one")]
        alignment: u64,
    },
    Release {
        id: String,
    },
}
fn one() -> u64 {
    1
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    FirstFit,
    BestFit,
    FixedBlock,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Step {
    pub index: usize,
    pub operation: String,
    pub allocated_bytes: u64,
    pub reserved_bytes: u64,
    pub fragmented_bytes: u64,
    pub reused_bytes: u64,
    pub failure: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub version: u32,
    pub strategy: Strategy,
    pub capacity: u64,
    pub peak_allocated_bytes: u64,
    pub peak_reserved_bytes: u64,
    pub allocation_failures: u64,
    pub successful_allocations: u64,
    pub reused_bytes: u64,
    pub steps: Vec<Step>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum SimError {
    Version(u32),
    InvalidAlignment { index: usize, value: u64 },
    ZeroSize { index: usize },
    Duplicate { index: usize, id: String },
    UnknownRelease { index: usize, id: String },
    Overflow { index: usize },
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SimError {}

#[derive(Clone, Debug)]
struct Live {
    start: u64,
    size: u64,
}
fn align_up(v: u64, a: u64) -> Option<u64> {
    v.checked_add(a - 1).map(|x| x / a * a)
}
pub fn replay(
    trace: &Trace,
    strategy: Strategy,
    capacity: u64,
    block_size: u64,
) -> Result<Report, SimError> {
    if trace.version != 1 {
        return Err(SimError::Version(trace.version));
    }
    let mut live: BTreeMap<String, Live> = BTreeMap::new();
    let mut free = vec![(0, capacity)];
    let mut recycled = BTreeSet::new();
    let mut steps = Vec::new();
    let (mut peak_a, mut peak_r, mut failures, mut successes, mut reused_total) = (0, 0, 0, 0, 0);
    for (i, e) in trace.events.iter().enumerate() {
        let mut failure = None;
        let op;
        let mut reused = 0;
        match e {
            Event::Allocate {
                id,
                bytes,
                alignment,
            } => {
                op = format!("allocate:{id}");
                if *bytes == 0 {
                    return Err(SimError::ZeroSize { index: i });
                }
                if *alignment == 0 || !alignment.is_power_of_two() {
                    return Err(SimError::InvalidAlignment {
                        index: i,
                        value: *alignment,
                    });
                }
                if live.contains_key(id) {
                    return Err(SimError::Duplicate {
                        index: i,
                        id: id.clone(),
                    });
                }
                let need = if strategy == Strategy::FixedBlock {
                    if block_size == 0 {
                        return Err(SimError::InvalidAlignment { index: i, value: 0 });
                    }
                    align_up(*bytes, block_size).ok_or(SimError::Overflow { index: i })?
                } else {
                    *bytes
                };
                let mut candidates = Vec::new();
                for (fi, (s, len)) in free.iter().enumerate() {
                    let p = align_up(*s, *alignment).ok_or(SimError::Overflow { index: i })?;
                    if p.checked_add(need).is_some_and(|end| end <= s + len) {
                        candidates.push((fi, p, need, *len));
                    }
                }
                let chosen = match strategy {
                    Strategy::FirstFit | Strategy::FixedBlock => candidates.first().copied(),
                    Strategy::BestFit => candidates.iter().min_by_key(|x| x.3).copied(),
                };
                if let Some((fi, p, n, _)) = chosen {
                    let (s, len) = free.remove(fi);
                    reused = if recycled.remove(&(s, len)) {
                        n.min(*bytes)
                    } else {
                        0
                    };
                    if p > s {
                        free.push((s, p - s));
                    }
                    if p + n < s + len {
                        free.push((p + n, s + len - p - n));
                    }
                    free.sort_unstable();
                    live.insert(id.clone(), Live { start: p, size: n });
                    successes += 1;
                    reused_total += reused;
                } else {
                    failures += 1;
                    failure = Some(format!(
                        "capacity or fragmentation: requested {bytes} bytes (reserved {need})"
                    ));
                }
            }
            Event::Release { id } => {
                op = format!("release:{id}");
                let Some(x) = live.remove(id) else {
                    return Err(SimError::UnknownRelease {
                        index: i,
                        id: id.clone(),
                    });
                };
                free.push((x.start, x.size));
                recycled.insert((x.start, x.size));
                free.sort_unstable();
                let mut merged: Vec<(u64, u64)> = Vec::new();
                for (s, n) in free.drain(..) {
                    if let Some(last) = merged.last_mut() {
                        if last.0 + last.1 == s {
                            last.1 += n;
                            continue;
                        }
                    }
                    merged.push((s, n));
                }
                free = merged;
            }
        }
        let allocated = live.values().map(|x| x.size).sum::<u64>();
        let reserved = capacity - free.iter().map(|x| x.1).sum::<u64>();
        peak_a = peak_a.max(allocated);
        peak_r = peak_r.max(reserved);
        steps.push(Step {
            index: i,
            operation: op,
            allocated_bytes: allocated,
            reserved_bytes: reserved,
            fragmented_bytes: reserved.saturating_sub(allocated),
            reused_bytes: reused,
            failure,
        });
    }
    Ok(Report {
        version: 1,
        strategy,
        capacity,
        peak_allocated_bytes: peak_a,
        peak_reserved_bytes: peak_r,
        allocation_failures: failures,
        successful_allocations: successes,
        reused_bytes: reused_total,
        steps,
    })
}

pub fn generate(
    seed: u64,
    count: usize,
    min_size: u64,
    max_size: u64,
    max_lifetime: usize,
) -> Trace {
    let mut x = seed;
    let mut rng = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut events = Vec::new();
    let mut active: Vec<(String, usize)> = Vec::new();
    for t in 0..count {
        let mut keep = Vec::new();
        for (id, end) in active.drain(..) {
            if end <= t {
                events.push(Event::Release { id });
            } else {
                keep.push((id, end));
            }
        }
        active = keep;
        let bytes = min_size + (rng() % (max_size - min_size + 1).max(1));
        let id = format!("tensor-{t}");
        events.push(Event::Allocate {
            id: id.clone(),
            bytes,
            alignment: 256,
        });
        active.push((id, t + 1 + (rng() % max_lifetime.max(1) as u64) as usize));
    }
    for (id, _) in active {
        events.push(Event::Release { id });
    }
    Trace { version: 1, events }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TRACE: &str = include_str!("../traces/sample.json");
    #[test]
    fn checked_replay_is_deterministic_and_bounded() {
        let trace: Trace = serde_json::from_str(TRACE).unwrap();
        for strategy in [Strategy::FirstFit, Strategy::BestFit, Strategy::FixedBlock] {
            let a = replay(&trace, strategy, 4096, 256).unwrap();
            let b = replay(&trace, strategy, 4096, 256).unwrap();
            assert_eq!(a, b);
            assert!(a
                .steps
                .iter()
                .all(|s| s.allocated_bytes <= s.reserved_bytes && s.reserved_bytes <= 4096));
            assert!(a.peak_reserved_bytes <= 4096);
            assert_eq!(a.steps.last().unwrap().allocated_bytes, 0);
        }
    }
    #[test]
    fn rejects_invalid_lifetimes() {
        let t = Trace {
            version: 1,
            events: vec![Event::Release { id: "gone".into() }],
        };
        assert!(matches!(
            replay(&t, Strategy::FirstFit, 8, 1),
            Err(SimError::UnknownRelease { index: 0, .. })
        ));
    }
}
