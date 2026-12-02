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
    pub retry_after_ns: i64,
    pub divergent: bool,
    pub shard_admissions: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub requests: usize,
    pub admitted: usize,
    pub rejected: usize,
    pub divergent_requests: usize,
    pub shard_decision_disagreements: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    pub rows: Vec<Row>,
    pub metrics: Metrics,
}

#[derive(Clone)]
struct Replication {
    due_ns: i64,
    key: String,
    state: State,
}

/// Replays requests against independent shard-local GCRA state. Each request
/// is also evaluated against every shard's currently visible state to measure
/// decision disagreement before the selected shard is updated.
pub fn replay(policy: Policy, config: &Config, requests: &[Request]) -> Result<Replay, String> {
    if config.shards == 0 || config.replication_delay_ns < 0 || config.max_clock_skew_ns < 0 {
        return Err("shards must be positive and delay/skew must be non-negative".into());
    }
    let mut states = vec![BTreeMap::<String, State>::new(); config.shards];
    let mut pending = VecDeque::<Replication>::new();
    let mut rows = Vec::with_capacity(requests.len());
    let mut metrics = Metrics::default();

    for (index, request) in requests.iter().enumerate() {
        let mut not_due = VecDeque::new();
        while let Some(update) = pending.pop_front() {
            if update.due_ns > request.timestamp_ns {
                not_due.push_back(update);
                continue;
            }
            for (shard, state) in states.iter_mut().enumerate() {
                if shard != update_source_shard(config, &update.key, config.shards) {
                    state.insert(update.key.clone(), update.state);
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
            let offset = config.clock_offsets_ns.get(shard).copied().unwrap_or(0)
                .clamp(-config.max_clock_skew_ns, config.max_clock_skew_ns);
            let local_now = request.timestamp_ns.saturating_add(offset);
            let state = state_map.get(&request.key).cloned().unwrap_or_default();
            let decision = evaluate(policy, &state, local_now, request.cost)
                .map_err(|error| format!("GCRA evaluation failed: {error:?}"))?;
            decisions.push(decision);
        }
        let first = decisions[0].allowed;
        let disagreement_count = decisions.iter().filter(|decision| decision.allowed != first).count();
        let divergent = disagreement_count > 0;
        let selected_decision = &decisions[selected];
        if selected_decision.allowed {
            states[selected].insert(request.key.clone(), selected_decision.state);
            pending.push_back(Replication {
                due_ns: request.timestamp_ns.saturating_add(config.replication_delay_ns),
                key: request.key.clone(),
                state: selected_decision.state,
            });
        }
        metrics.requests += 1;
        if selected_decision.allowed { metrics.admitted += 1; } else { metrics.rejected += 1; }
        if divergent { metrics.divergent_requests += 1; }
        metrics.shard_decision_disagreements += disagreement_count;
        rows.push(Row {
            request_index: index,
            shard: selected,
            allowed: selected_decision.allowed,
            retry_after_ns: selected_decision.retry_after_ns,
            divergent,
            shard_admissions: decisions.iter().filter(|decision| decision.allowed).count(),
        });
    }
    Ok(Replay { rows, metrics })
}

fn update_source_shard(config: &Config, key: &str, shards: usize) -> usize {
    match config.routing {
        Routing::ByKey => hash_key(key) as usize % shards,
        // Replication snapshots are broadcast regardless of the original
        // round-robin target. The sentinel ensures every shard receives them.
        Routing::RoundRobin => shards,
    }
}

fn hash_key(key: &str) -> u64 {
    key.as_bytes().iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_robin_with_delayed_replication_exposes_repeatable_divergence() {
        let config = Config {
            shards: 2,
            replication_delay_ns: 10,
            max_clock_skew_ns: 0,
            clock_offsets_ns: vec![],
            routing: Routing::RoundRobin,
        };
        let requests = (0..4).map(|_| Request { key: "k".into(), timestamp_ns: 0, cost: 1 }).collect::<Vec<_>>();
        let policy = Policy { rate_per_second: 1_000_000_000, burst: 1 };
        let a = replay(policy, &config, &requests).unwrap();
        let b = replay(policy, &config, &requests).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.rows.iter().map(|row| row.allowed).collect::<Vec<_>>(), vec![true, true, false, false]);
        assert!(a.metrics.divergent_requests > 0);
    }
}
