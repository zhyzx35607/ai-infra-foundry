pub mod schema;

use schema::{Model, Workload};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Admission {
        time_ms: u64,
        request_id: String,
        accepted: bool,
    },
    Allocation {
        time_ms: u64,
        request_id: String,
        bytes: u64,
    },
    Growth {
        time_ms: u64,
        request_id: String,
        tokens: u64,
        bytes: u64,
    },
    Release {
        time_ms: u64,
        request_id: String,
        bytes: u64,
    },
    AdmissionFailure {
        time_ms: u64,
        request_id: String,
        needed_bytes: u64,
        available_bytes: u64,
    },
    Eviction {
        time_ms: u64,
        request_id: String,
        bytes: u64,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Summary {
    pub capacity_bytes: u64,
    pub peak_bytes: u64,
    pub admitted_requests: u64,
    pub failed_requests: u64,
    pub evicted_requests: u64,
    pub events: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Trace {
    pub events: Vec<Event>,
    pub summary: Summary,
}

#[derive(Debug)]
pub struct SimError(String);
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SimError {}
impl From<schema::SchemaError> for SimError {
    fn from(value: schema::SchemaError) -> Self {
        Self(value.to_string())
    }
}

/// Simulates requests in event-time order. A token occupies the model's full KV footprint.
///
/// # Errors
/// Returns an error for invalid model/workload values or checked arithmetic overflow.
#[allow(clippy::too_many_lines)]
pub fn simulate(
    model: &Model,
    workload: &Workload,
    capacity_bytes: u64,
) -> Result<Trace, SimError> {
    model.validate()?;
    workload.validate()?;
    let bytes_per_token = model.bytes_per_token()?;
    let mut requests = workload.sample_requests()?;
    requests.sort_by(|a, b| (a.arrival_ms, &a.id).cmp(&(b.arrival_ms, &b.id)));
    let mut events = Vec::new();
    let mut active: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    let mut used = 0_u64;
    let mut peak = 0_u64;
    let mut admitted = 0_u64;
    let mut failed = 0_u64;
    let mut evicted = 0_u64;

    // Each request is admitted with its prompt, then grows one token per step.
    // On pressure, evict the oldest active request before rejecting the newcomer.
    let mut queue = Vec::new();
    for request in requests {
        queue.push((
            request.arrival_ms,
            1_u8,
            request.id.clone(),
            request.prompt_tokens,
            request.generation_tokens,
        ));
        for token in 1..=request.generation_tokens {
            let t = request
                .arrival_ms
                .checked_add(token)
                .ok_or_else(|| SimError("time overflow".into()))?;
            queue.push((
                t,
                0,
                request.id.clone(),
                request.prompt_tokens,
                request.generation_tokens,
            ));
        }
    }
    queue.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    let mut seen = BTreeSet::new();
    for (time, kind, id, prompt, generation) in queue {
        if kind == 1 {
            if seen.contains(&id) {
                continue;
            }
            seen.insert(id.clone());
            let initial = prompt
                .checked_mul(bytes_per_token)
                .ok_or_else(|| SimError("allocation overflow".into()))?;
            while used.checked_add(initial).is_none_or(|v| v > capacity_bytes) {
                let Some((oldest, (bytes, _, _))) = active
                    .iter()
                    .min_by_key(|(_, (_, arrival, _))| *arrival)
                    .map(|(id, v)| (id.clone(), *v))
                else {
                    break;
                };
                active.remove(&oldest);
                used -= bytes;
                events.push(Event::Eviction {
                    time_ms: time,
                    request_id: oldest,
                    bytes,
                });
                evicted += 1;
            }
            let accepted = used
                .checked_add(initial)
                .is_some_and(|v| v <= capacity_bytes);
            events.push(Event::Admission {
                time_ms: time,
                request_id: id.clone(),
                accepted,
            });
            if accepted {
                used += initial;
                peak = peak.max(used);
                active.insert(id.clone(), (initial, time, generation));
                admitted += 1;
                events.push(Event::Allocation {
                    time_ms: time,
                    request_id: id.clone(),
                    bytes: initial,
                });
                if generation == 0 {
                    let (bytes, _, _) = active
                        .remove(&id)
                        .ok_or_else(|| SimError("admitted request disappeared".into()))?;
                    used -= bytes;
                    events.push(Event::Release {
                        time_ms: time,
                        request_id: id,
                        bytes,
                    });
                }
            } else {
                failed += 1;
                events.push(Event::AdmissionFailure {
                    time_ms: time,
                    request_id: id,
                    needed_bytes: initial,
                    available_bytes: capacity_bytes.saturating_sub(used),
                });
            }
            continue;
        }
        let Some((current, arrival, total_generation)) = active.get(&id).copied() else {
            continue;
        };
        let generated = time.saturating_sub(arrival).min(total_generation);
        let target_tokens = prompt.saturating_add(generated);
        let target = target_tokens
            .checked_mul(bytes_per_token)
            .ok_or_else(|| SimError("allocation overflow".into()))?;
        if target > current {
            let extra = target - current;
            while used.checked_add(extra).is_none_or(|v| v > capacity_bytes) {
                let Some((oldest, (bytes, _, _))) = active
                    .iter()
                    .filter(|(other, _)| *other != &id)
                    .min_by_key(|(_, (_, a, _))| *a)
                    .map(|(r, v)| (r.clone(), *v))
                else {
                    break;
                };
                active.remove(&oldest);
                used -= bytes;
                events.push(Event::Eviction {
                    time_ms: time,
                    request_id: oldest,
                    bytes,
                });
                evicted += 1;
            }
            if used.checked_add(extra).is_some_and(|v| v <= capacity_bytes) {
                used += extra;
                peak = peak.max(used);
                active.insert(id.clone(), (target, arrival, total_generation));
                events.push(Event::Growth {
                    time_ms: time,
                    request_id: id.clone(),
                    tokens: 1,
                    bytes: extra,
                });
            } else {
                active.remove(&id);
                used -= current;
                events.push(Event::Eviction {
                    time_ms: time,
                    request_id: id,
                    bytes: current,
                });
                evicted += 1;
                continue;
            }
        }
        if generated >= total_generation {
            let (bytes, _, _) = active
                .remove(&id)
                .ok_or_else(|| SimError("completed request disappeared".into()))?;
            used -= bytes;
            events.push(Event::Release {
                time_ms: time,
                request_id: id,
                bytes,
            });
        }
    }
    let summary = Summary {
        capacity_bytes,
        peak_bytes: peak,
        admitted_requests: admitted,
        failed_requests: failed,
        evicted_requests: evicted,
        events: events.len() as u64,
    };
    Ok(Trace { events, summary })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Arrival, Distribution, Model, SequenceLengths, Workload};

    fn fixture() -> (Model, Workload) {
        (
            Model {
                layers: 1,
                kv_heads: 1,
                head_dim: 1,
                dtype_bytes: 1,
            },
            Workload {
                seed: 7,
                requests: 1,
                duration_ms: 20,
                arrival: Arrival::Fixed { interval_ms: 10 },
                prompt: SequenceLengths {
                    distribution: Distribution::Fixed { value: 2 },
                },
                generation: SequenceLengths {
                    distribution: Distribution::Fixed { value: 2 },
                },
            },
        )
    }

    #[test]
    fn fixture_accounts_for_prompt_growth_and_release() {
        let (model, workload) = fixture();
        let trace = simulate(&model, &workload, 20).unwrap();
        assert_eq!(trace.summary.peak_bytes, 8); // 2 prompt + 2 generated tokens, each KV byte is doubled.
        assert_eq!(trace.summary.admitted_requests, 1);
        assert!(trace
            .events
            .iter()
            .any(|event| matches!(event, Event::Release { bytes: 8, .. })));
    }
}
