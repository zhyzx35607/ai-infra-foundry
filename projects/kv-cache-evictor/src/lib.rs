use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub deadline: u64,
    pub remaining_context_tokens: u64,
    pub recompute_cost: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Block {
    pub id: String,
    pub request_id: String,
    pub memory: u64,
    pub accessed_at: u64,
    /// Context tokens represented by this block. Zero means unspecified.
    #[serde(default)]
    pub context_tokens: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Access {
        at: u64,
        request_id: String,
    },
    Allocate {
        at: u64,
        request: Request,
        blocks: Vec<Block>,
    },
    Release {
        at: u64,
        request_id: String,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Lru,
    CostAware,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Eviction {
    pub at: u64,
    pub request_id: String,
    pub block_ids: Vec<String>,
    pub memory: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub policy: Policy,
    pub capacity: u64,
    pub peak_memory: u64,
    pub evicted_requests: u64,
    pub evicted_blocks: u64,
    pub recomputations: u64,
    pub recompute_cost: u64,
    pub deadline_misses: u64,
    pub evictions: Vec<Eviction>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Trace {
    pub capacity: u64,
    pub events: Vec<Event>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SimError {
    DuplicateRequest(String),
    DuplicateBlock(String),
    UnknownRequest(String),
    EmptyAllocation(String),
    AllocationExceedsCapacity(String),
    MissingHeader,
    ZeroCapacity,
    TimeWentBackwards { previous: u64, current: u64 },
    ArithmeticOverflow,
}

impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateRequest(id) => write!(f, "duplicate or inconsistent request {id}"),
            Self::DuplicateBlock(id) => write!(f, "duplicate or invalid block {id}"),
            Self::UnknownRequest(id) => write!(f, "unknown request {id}"),
            Self::EmptyAllocation(id) => write!(f, "request {id} has no blocks"),
            Self::AllocationExceedsCapacity(id) => {
                write!(f, "allocation for {id} exceeds capacity")
            }
            Self::MissingHeader => f.write_str("trace is missing its capacity header"),
            Self::ZeroCapacity => f.write_str("capacity must be greater than zero"),
            Self::TimeWentBackwards { previous, current } => {
                write!(f, "event time moved backwards from {previous} to {current}")
            }
            Self::ArithmeticOverflow => f.write_str("memory accounting overflow"),
        }
    }
}

impl std::error::Error for SimError {}

#[derive(Clone)]
struct Resident {
    request: Request,
    blocks: Vec<Block>,
    touched: u64,
}

pub fn simulate(trace: &Trace, policy: Policy) -> Result<Report, SimError> {
    if trace.capacity == 0 {
        return Err(SimError::ZeroCapacity);
    }
    let mut resident = BTreeMap::<String, Resident>::new();
    let mut known = BTreeMap::<String, Request>::new();
    let mut seen_blocks = BTreeSet::new();
    let mut memory = 0u64;
    let mut peak = 0u64;
    let (
        mut evicted_requests,
        mut evicted_blocks,
        mut recomputations,
        mut recompute_cost,
        mut deadline_misses,
    ) = (0, 0, 0u64, 0u64, 0);
    let mut evictions = Vec::new();
    let mut previous_at = 0;
    for event in &trace.events {
        let at = match event {
            Event::Access { at, .. } | Event::Allocate { at, .. } | Event::Release { at, .. } => {
                *at
            }
        };
        if at < previous_at {
            return Err(SimError::TimeWentBackwards {
                previous: previous_at,
                current: at,
            });
        }
        previous_at = at;
        match event {
            Event::Access { at, request_id } => {
                if let Some(entry) = resident.get_mut(request_id) {
                    entry.touched = *at;
                    for block in &mut entry.blocks {
                        block.accessed_at = *at;
                    }
                } else {
                    let req = known
                        .get(request_id)
                        .ok_or_else(|| SimError::UnknownRequest(request_id.clone()))?;
                    recomputations += 1;
                    recompute_cost += req.recompute_cost;
                    if *at > req.deadline {
                        deadline_misses += 1;
                    }
                }
            }
            Event::Allocate {
                at,
                request,
                blocks,
            } => {
                let first_allocation = !known.contains_key(&request.id);
                if first_allocation {
                    known.insert(request.id.clone(), request.clone());
                } else if known.get(&request.id) != Some(request) {
                    return Err(SimError::DuplicateRequest(request.id.clone()));
                }
                if resident.contains_key(&request.id) {
                    return Err(SimError::DuplicateRequest(request.id.clone()));
                }
                if blocks.is_empty() {
                    return Err(SimError::EmptyAllocation(request.id.clone()));
                }
                if blocks.iter().any(|b| {
                    b.request_id != request.id || b.memory == 0 || seen_blocks.contains(&b.id)
                }) {
                    return Err(SimError::DuplicateBlock(
                        blocks
                            .iter()
                            .find(|b| seen_blocks.contains(&b.id))
                            .map_or_else(|| request.id.clone(), |b| b.id.clone()),
                    ));
                }
                let needed = blocks
                    .iter()
                    .try_fold(0u64, |sum, b| sum.checked_add(b.memory))
                    .ok_or(SimError::ArithmeticOverflow)?;
                if needed > trace.capacity {
                    return Err(SimError::AllocationExceedsCapacity(request.id.clone()));
                }
                while memory
                    .checked_add(needed)
                    .ok_or(SimError::ArithmeticOverflow)?
                    > trace.capacity
                {
                    let victim_id = resident
                        .iter()
                        .min_by(|(id_a, a), (id_b, b)| {
                            let key = |id: &str, r: &Resident| match policy {
                                Policy::Lru => (r.touched, 0u64, 0u64, id.to_owned()),
                                Policy::CostAware => {
                                    // Evict low work value first. Remaining context increases replay work;
                                    // deadline proximity increases urgency and therefore retention value.
                                    let slack = r.request.deadline.saturating_sub(*at);
                                    let context: u64 =
                                        r.blocks.iter().map(|b| b.context_tokens).sum();
                                    let work = r
                                        .request
                                        .recompute_cost
                                        .saturating_add(context)
                                        .saturating_add(r.request.remaining_context_tokens);
                                    let urgency = u64::MAX.saturating_sub(slack);
                                    (work, r.touched, urgency, id.to_owned())
                                }
                            };
                            key(id_a, a).cmp(&key(id_b, b))
                        })
                        .map(|(id, _)| id.clone())
                        .expect("capacity checked and request fits");
                    let victim = resident.remove(&victim_id).expect("selected resident");
                    let reclaimed: u64 = victim.blocks.iter().map(|b| b.memory).sum();
                    memory -= reclaimed;
                    evicted_blocks += victim.blocks.len() as u64;
                    evicted_requests += 1;
                    evictions.push(Eviction { at: *at, request_id: victim_id, block_ids: victim.blocks.iter().map(|b| b.id.clone()).collect(), memory: reclaimed,
                        reason: match policy {
                            Policy::Lru => format!("least recently used (last access {})", victim.touched),
                            Policy::CostAware => format!("lowest work value (last access {}, recompute cost {}, remaining context {}, deadline slack {})", victim.touched, victim.request.recompute_cost, victim.request.remaining_context_tokens, victim.request.deadline.saturating_sub(*at)),
                        }});
                }
                if first_allocation {
                    for b in blocks {
                        seen_blocks.insert(b.id.clone());
                    }
                }
                memory += needed;
                peak = peak.max(memory);
                resident.insert(
                    request.id.clone(),
                    Resident {
                        request: request.clone(),
                        blocks: blocks.clone(),
                        touched: *at,
                    },
                );
                if *at > request.deadline {
                    deadline_misses += 1;
                }
            }
            Event::Release { request_id, .. } => {
                if let Some(entry) = resident.remove(request_id) {
                    memory -= entry.blocks.iter().map(|b| b.memory).sum::<u64>();
                }
            }
        }
    }
    Ok(Report {
        policy,
        capacity: trace.capacity,
        peak_memory: peak,
        evicted_requests,
        evicted_blocks,
        recomputations,
        recompute_cost,
        deadline_misses,
        evictions,
    })
}

pub fn parse_jsonl(input: &str) -> Result<Trace, serde_json::Error> {
    #[derive(Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum Line {
        Header {
            capacity: u64,
        },
        Access {
            at: u64,
            request_id: String,
        },
        Allocate {
            at: u64,
            request: Request,
            blocks: Vec<Block>,
        },
        Release {
            at: u64,
            request_id: String,
        },
    }
    let mut capacity = None;
    let mut events = Vec::new();
    for line in input.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<Line>(line)? {
            Line::Header { capacity: c } => {
                if capacity.replace(c).is_some() {
                    return Err(<serde_json::Error as serde::de::Error>::custom(
                        "duplicate header",
                    ));
                }
            }
            Line::Access { at, request_id } => events.push(Event::Access { at, request_id }),
            Line::Allocate {
                at,
                request,
                blocks,
            } => events.push(Event::Allocate {
                at,
                request,
                blocks,
            }),
            Line::Release { at, request_id } => events.push(Event::Release { at, request_id }),
        }
    }
    Ok(Trace {
        capacity: capacity
            .ok_or_else(|| <serde_json::Error as serde::de::Error>::custom("missing header"))?,
        events,
    })
}

pub fn synthetic_trace(seed: u64, count: usize, capacity: u64) -> Trace {
    let mut state = seed;
    let mut events = Vec::new();
    for i in 0..count {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let size = 1 + (state >> 32) % capacity.clamp(1, 8);
        let id = format!("r{i}");
        events.push(Event::Allocate {
            at: (i * 2) as u64,
            request: Request {
                id: id.clone(),
                deadline: (i * 2 + 10) as u64,
                remaining_context_tokens: size * 128,
                recompute_cost: (state >> 16) % 100,
            },
            blocks: vec![Block {
                id: format!("b{i}"),
                request_id: id,
                memory: size,
                accessed_at: (i * 2) as u64,
                context_tokens: size * 128,
            }],
        });
        if i > 1 {
            events.push(Event::Access {
                at: (i * 2 + 1) as u64,
                request_id: format!("r{}", (state as usize) % i),
            });
        }
    }
    Trace { capacity, events }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policies_are_deterministic_bounded_and_cost_aware_changes_victim() {
        let mk = |id: &str, at, cost, memory| Event::Allocate {
            at,
            request: Request {
                id: id.into(),
                deadline: 100,
                remaining_context_tokens: 64,
                recompute_cost: cost,
            },
            blocks: vec![Block {
                id: format!("b{id}"),
                request_id: id.into(),
                memory,
                accessed_at: at,
                context_tokens: 0,
            }],
        };
        let trace = Trace {
            capacity: 10,
            events: vec![
                mk("cheap", 0, 1, 4),
                mk("valuable", 1, 90, 4),
                Event::Access {
                    at: 2,
                    request_id: "cheap".into(),
                },
                mk("new", 3, 10, 5),
            ],
        };
        let lru = simulate(&trace, Policy::Lru).unwrap();
        let aware = simulate(&trace, Policy::CostAware).unwrap();
        assert_eq!(lru, simulate(&trace, Policy::Lru).unwrap());
        assert_eq!(aware, simulate(&trace, Policy::CostAware).unwrap());
        assert!(lru.peak_memory <= trace.capacity && aware.peak_memory <= trace.capacity);
        assert_eq!(lru.evictions[0].request_id, "valuable");
        assert_eq!(aware.evictions[0].request_id, "cheap");
        assert!(aware.evictions[0].reason.contains("recompute cost"));
    }

    #[test]
    fn jsonl_replay_counts_reload_cost() {
        let trace = Trace {
            capacity: 4,
            events: vec![
                Event::Allocate {
                    at: 0,
                    request: Request {
                        id: "a".into(),
                        deadline: 2,
                        remaining_context_tokens: 10,
                        recompute_cost: 7,
                    },
                    blocks: vec![Block {
                        id: "a0".into(),
                        request_id: "a".into(),
                        memory: 4,
                        accessed_at: 0,
                        context_tokens: 10,
                    }],
                },
                Event::Allocate {
                    at: 1,
                    request: Request {
                        id: "b".into(),
                        deadline: 5,
                        remaining_context_tokens: 10,
                        recompute_cost: 2,
                    },
                    blocks: vec![Block {
                        id: "b0".into(),
                        request_id: "b".into(),
                        memory: 4,
                        accessed_at: 1,
                        context_tokens: 10,
                    }],
                },
                Event::Access {
                    at: 3,
                    request_id: "a".into(),
                },
            ],
        };
        let report = simulate(&trace, Policy::Lru).unwrap();
        assert_eq!(
            (
                report.recomputations,
                report.recompute_cost,
                report.deadline_misses
            ),
            (1, 7, 1)
        );
        let jsonl = format!(
            "{{\"type\":\"header\",\"capacity\":4}}\n{}",
            serde_json::to_string(&trace.events[0]).unwrap()
        );
        assert_eq!(parse_jsonl(&jsonl).unwrap().capacity, 4);
    }

    #[test]
    fn fixed_seed_trace_stays_bounded_and_reports_policy_costs_deterministically() {
        let trace = synthetic_trace(7, 40, 16);
        for policy in [Policy::Lru, Policy::CostAware] {
            let first = simulate(&trace, policy).unwrap();
            assert_eq!(first, simulate(&trace, policy).unwrap());
            assert!(first.peak_memory <= trace.capacity);
            assert!(first.evicted_blocks > 0);
        }
        let lru = simulate(&trace, Policy::Lru).unwrap();
        let aware = simulate(&trace, Policy::CostAware).unwrap();
        assert_ne!(lru.evictions, aware.evictions);
        assert!(lru.recompute_cost > 0 && aware.recompute_cost > 0);
    }

    #[test]
    fn simulator_rejects_invalid_capacity_and_non_monotonic_events() {
        let mut trace = synthetic_trace(1, 1, 1);
        trace.capacity = 0;
        assert_eq!(simulate(&trace, Policy::Lru), Err(SimError::ZeroCapacity));

        let mut trace = synthetic_trace(1, 2, 8);
        trace.events = vec![
            Event::Release {
                at: 2,
                request_id: "r0".into(),
            },
            Event::Release {
                at: 1,
                request_id: "r0".into(),
            },
        ];
        assert!(matches!(
            simulate(&trace, Policy::Lru),
            Err(SimError::TimeWentBackwards { .. })
        ));
    }
}
