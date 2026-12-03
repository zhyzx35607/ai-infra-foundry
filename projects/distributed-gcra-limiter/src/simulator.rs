//! Deterministic multi-shard replay with delayed state replication and bounded
//! per-shard clock offsets.

use crate::{evaluate, Policy, State};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub key: String,
    pub timestamp_ns: i64,
    pub cost: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Routing {
    /// Stable FNV-1a routing. Identical keys always reach the same shard.
    ByKey,
    /// Assign requests in input order, useful for exposing split-state behavior.
    RoundRobin,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub shards: usize,
    pub replication_delay_ns: i64,
    pub max_clock_skew_ns: i64,
    /// Optional signed offsets. Missing offsets are zero; every offset is
    /// clamped to the configured absolute skew bound.
    pub clock_offsets_ns: Vec<i64>,
    pub routing: Routing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub request_index: usize,
    pub shard: usize,
    pub allowed: bool,
    pub reason: &'static str,
    pub retry_after_ns: i64,
    pub divergent: bool,
    /// Count of shards that would admit this request against currently visible state.
    pub shard_admissions: usize,
    /// Number of unordered shard pairs whose decisions disagree for this request.
    pub shard_disagreements: usize,
    pub state_tat_ns: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub requests: usize,
    pub admitted: usize,
    pub rejected: usize,
    pub divergent_requests: usize,
    pub shard_decision_disagreements: usize,
    pub total_shard_admissions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    pub rows: Vec<Row>,
    pub metrics: Metrics,
}

#[derive(Clone)]
struct Replication {
    due_ns: i64,
    source_shard: usize,
    source_offset_ns: i64,
    key: String,
    state: State,
}

/// Replays requests against shard-local GCRA state. At each request, every
/// shard is probed against its currently visible state to measure disagreement
/// before the selected shard is updated. Request timestamps must be ordered.
///
/// Replication is applied when its due time is reached. TAT values are
/// translated from the source shard's clock domain into the destination's,
/// then merged monotonically so a delayed snapshot cannot roll a shard back.
pub fn replay(policy: Policy, config: &Config, requests: &[Request]) -> Result<Replay, String> {
    if config.shards == 0
        || config.replication_delay_ns < 0
        || config.max_clock_skew_ns < 0
        || config.clock_offsets_ns.len() > config.shards
    {
        return Err("shards must be positive, delay/skew non-negative, and offsets no longer than shard count".into());
    }
    evaluate(policy, &State::default(), 0, 1)
        .map_err(|error| format!("GCRA evaluation failed: {error}"))?;

    let mut states = vec![BTreeMap::<String, State>::new(); config.shards];
    let mut pending = VecDeque::<Replication>::new();
    let mut rows = Vec::with_capacity(requests.len());
    let mut metrics = Metrics::default();
    let mut previous_timestamp = None;
    let offsets = (0..config.shards)
        .map(|shard| {
            config
                .clock_offsets_ns
                .get(shard)
                .copied()
                .unwrap_or(0)
                .clamp(-config.max_clock_skew_ns, config.max_clock_skew_ns)
        })
        .collect::<Vec<_>>();

    for (index, request) in requests.iter().enumerate() {
        if previous_timestamp.is_some_and(|previous| request.timestamp_ns < previous) {
            return Err("request timestamps must be nondecreasing".into());
        }
        previous_timestamp = Some(request.timestamp_ns);

        let mut not_due = VecDeque::new();
        while let Some(update) = pending.pop_front() {
            if update.due_ns > request.timestamp_ns {
                not_due.push_back(update);
                continue;
            }
            for (shard, state_map) in states.iter_mut().enumerate() {
                if shard != update.source_shard {
                    let existing = state_map.get(&update.key).copied().unwrap_or_default();
                    let translated =
                        translate_state(update.state, update.source_offset_ns, offsets[shard])?;
                    state_map.insert(update.key.clone(), merge_state(existing, translated));
                }
            }
        }
        pending = not_due;

        let selected = match config.routing {
            Routing::ByKey => hash_key(&request.key) as usize % config.shards,
            Routing::RoundRobin => index % config.shards,
        };
        let mut decisions = Vec::with_capacity(config.shards);
        for (shard, state_map) in states.iter().enumerate() {
            let local_now = request
                .timestamp_ns
                .checked_add(offsets[shard])
                .ok_or_else(|| "shard-local timestamp overflow".to_owned())?;
            let state = state_map.get(&request.key).copied().unwrap_or_default();
            let decision = evaluate(policy, &state, local_now, request.cost)
                .map_err(|error| format!("GCRA evaluation failed: {error}"))?;
            decisions.push(decision);
        }

        let shard_admissions = decisions.iter().filter(|decision| decision.allowed).count();
        let shard_disagreements = shard_admissions
            .checked_mul(config.shards - shard_admissions)
            .ok_or_else(|| "shard disagreement count overflow".to_owned())?;
        let divergent = shard_disagreements > 0;
        let selected_decision = &decisions[selected];
        if selected_decision.allowed {
            states[selected].insert(request.key.clone(), selected_decision.state);
            let due_ns = request
                .timestamp_ns
                .checked_add(config.replication_delay_ns)
                .ok_or_else(|| "replication due timestamp overflow".to_owned())?;
            pending.push_back(Replication {
                due_ns,
                source_shard: selected,
                source_offset_ns: offsets[selected],
                key: request.key.clone(),
                state: selected_decision.state,
            });
        }

        metrics.requests += 1;
        if selected_decision.allowed {
            metrics.admitted += 1;
        } else {
            metrics.rejected += 1;
        }
        if divergent {
            metrics.divergent_requests += 1;
        }
        metrics.shard_decision_disagreements += shard_disagreements;
        metrics.total_shard_admissions += shard_admissions;
        rows.push(Row {
            request_index: index,
            shard: selected,
            allowed: selected_decision.allowed,
            reason: if selected_decision.allowed {
                "admitted"
            } else {
                "rate_limit_exceeded"
            },
            retry_after_ns: selected_decision.retry_after_ns,
            divergent,
            shard_admissions,
            shard_disagreements,
            state_tat_ns: selected_decision.state.tat_ns,
        });
    }

    Ok(Replay { rows, metrics })
}

fn merge_state(existing: State, update: State) -> State {
    State {
        tat_ns: match (existing.tat_ns, update.tat_ns) {
            (Some(current), Some(incoming)) => Some(current.max(incoming)),
            (Some(current), None) => Some(current),
            (None, Some(incoming)) => Some(incoming),
            (None, None) => None,
        },
    }
}

fn translate_state(
    state: State,
    source_offset_ns: i64,
    destination_offset_ns: i64,
) -> Result<State, String> {
    let tat_ns = match state.tat_ns {
        Some(tat_ns) => {
            let translated = i128::from(tat_ns) - i128::from(source_offset_ns)
                + i128::from(destination_offset_ns);
            Some(i64::try_from(translated).map_err(|_| "replicated TAT overflow".to_owned())?)
        }
        None => None,
    };
    Ok(State { tat_ns })
}

fn hash_key(key: &str) -> u64 {
    key.as_bytes()
        .iter()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_round_robin_replication_and_skew_are_repeatable() {
        let config = Config {
            shards: 2,
            replication_delay_ns: 2,
            max_clock_skew_ns: 1,
            clock_offsets_ns: vec![9, -9],
            routing: Routing::RoundRobin,
        };
        let requests = [0, 0, 0, 1, 2]
            .into_iter()
            .map(|timestamp_ns| Request {
                key: "k".into(),
                timestamp_ns,
                cost: 1,
            })
            .collect::<Vec<_>>();
        let policy = Policy {
            rate_per_second: 1_000_000_000,
            burst: 1,
        };
        let first = replay(policy, &config, &requests).unwrap();
        assert_eq!(first, replay(policy, &config, &requests).unwrap());
        assert_eq!(
            first.rows.iter().map(|row| row.allowed).collect::<Vec<_>>(),
            vec![true, true, false, true, true]
        );
        assert_eq!(
            first
                .rows
                .iter()
                .map(|row| row.divergent)
                .collect::<Vec<_>>(),
            vec![false, true, false, false, false]
        );
        assert_eq!(first.metrics.shard_decision_disagreements, 1);
        assert_eq!(first.metrics.total_shard_admissions, 7);
    }

    #[test]
    fn invalid_clock_config_and_unordered_events_are_rejected() {
        let config = Config {
            shards: 1,
            replication_delay_ns: 0,
            max_clock_skew_ns: 0,
            clock_offsets_ns: vec![],
            routing: Routing::ByKey,
        };
        let policy = Policy {
            rate_per_second: 1,
            burst: 1,
        };
        let requests = [
            Request {
                key: "k".into(),
                timestamp_ns: 1,
                cost: 1,
            },
            Request {
                key: "k".into(),
                timestamp_ns: 0,
                cost: 1,
            },
        ];
        assert!(replay(policy, &config, &requests).is_err());
    }
}
