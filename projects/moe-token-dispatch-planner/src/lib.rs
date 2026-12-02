//! Deterministic, weight-free model of expert-parallel token dispatch.
//!
//! Each trace row lists experts in descending routing preference. The first
//! `top_k` entries are the requested routes; later entries are considered in
//! order only when the reroute policy encounters a full expert.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_TOKENS: usize = 100_000;
pub const MAX_EXPERTS: usize = 4_096;
pub const MAX_RANKS: usize = 1_024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Input {
    pub tokens: Vec<TokenRoute>,
    pub experts: usize,
    pub ranks: usize,
    pub top_k: usize,
    pub capacity_factor: f64,
    /// Bytes transferred for each accepted token/expert assignment.
    pub hidden_size_bytes: u64,
    /// Rank index for each expert, indexed by expert id.
    pub expert_ranks: Vec<usize>,
    pub overflow_policy: OverflowPolicy,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TokenRoute {
    pub source_rank: usize,
    /// Distinct expert ids in stable descending preference order. At least
    /// `top_k` candidates are required; alternatives after `top_k` are used
    /// only by `reroute`.
    pub expert_order: Vec<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    Drop,
    Reroute,
    Overflow,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub schema_version: u8,
    pub capacity_per_expert: usize,
    pub metrics: Metrics,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub tokens: usize,
    pub requested_assignments: usize,
    pub accepted_assignments: usize,
    pub dropped_assignments: usize,
    pub rerouted_assignments: usize,
    pub overflow_assignments: usize,
    pub retained_tokens: usize,
    pub expert_loads: Vec<usize>,
    /// Accepted loads divided by capacity; zero if capacity is zero.
    pub expert_utilization: Vec<f64>,
    /// Unused allocated expert slots. Overflow assignments do not increase
    /// allocated capacity and therefore cannot make padding negative.
    pub padding_waste_slots: usize,
    pub rank_traffic: Vec<RankTraffic>,
    /// Sum of rank send bytes (each remote assignment counted once).
    pub all_to_all_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RankTraffic {
    pub rank: usize,
    pub send_assignments: usize,
    pub receive_assignments: usize,
    pub send_bytes: u64,
    pub receive_bytes: u64,
}

impl Input {
    pub fn validate(&self) -> Result<(), String> {
        if self.experts == 0 || self.experts > MAX_EXPERTS {
            return Err("experts must be between 1 and 4096".into());
        }
        if self.ranks == 0 || self.ranks > MAX_RANKS {
            return Err("ranks must be between 1 and 1024".into());
        }
        if self.tokens.len() > MAX_TOKENS {
            return Err("trace exceeds 100000 tokens".into());
        }
        if self.top_k == 0 || self.top_k > self.experts {
            return Err("top_k must be between 1 and experts".into());
        }
        if !self.capacity_factor.is_finite() || !(0.0..=1000.0).contains(&self.capacity_factor) {
            return Err("capacity_factor must be finite and in [0, 1000]".into());
        }
        if self.hidden_size_bytes == 0 {
            return Err("hidden_size_bytes must be positive".into());
        }
        if self.expert_ranks.len() != self.experts {
            return Err("expert_ranks must contain one rank per expert".into());
        }
        if self.expert_ranks.iter().any(|&rank| rank >= self.ranks) {
            return Err("expert placement rank is outside configured ranks".into());
        }
        for token in &self.tokens {
            if token.source_rank >= self.ranks {
                return Err("token source rank is outside configured ranks".into());
            }
            if token.expert_order.len() < self.top_k || token.expert_order.len() > self.experts {
                return Err("each token must list top_k through experts ranked candidates".into());
            }
            let mut seen = HashSet::with_capacity(token.expert_order.len());
            if token
                .expert_order
                .iter()
                .any(|&expert| expert >= self.experts || !seen.insert(expert))
            {
                return Err("expert candidates must be valid and distinct".into());
            }
        }
        self.tokens
            .len()
            .checked_mul(self.top_k)
            .ok_or_else(|| "requested assignment count overflows usize".to_string())?;
        Ok(())
    }
}

pub fn simulate(input: &Input) -> Result<Report, String> {
    input.validate()?;
    let token_count = input.tokens.len();
    let requested_assignments = token_count
        .checked_mul(input.top_k)
        .ok_or_else(|| "requested assignment count overflows usize".to_string())?;
    let capacity_value =
        (token_count as f64 * input.top_k as f64 / input.experts as f64) * input.capacity_factor;
    if !capacity_value.is_finite() || capacity_value.ceil() > usize::MAX as f64 {
        return Err("expert capacity exceeds usize".into());
    }
    let capacity = capacity_value.ceil() as usize;
    let mut loads = vec![0usize; input.experts];
    let mut rank_traffic = (0..input.ranks)
        .map(|rank| RankTraffic {
            rank,
            send_assignments: 0,
            receive_assignments: 0,
            send_bytes: 0,
            receive_bytes: 0,
        })
        .collect::<Vec<_>>();
    let mut accepted_assignments = 0usize;
    let mut dropped_assignments = 0usize;
    let mut rerouted_assignments = 0usize;
    let mut overflow_assignments = 0usize;
    let mut retained_tokens = 0usize;

    for token in &input.tokens {
        let mut accepted_for_token = 0usize;
        for &requested_expert in token.expert_order.iter().take(input.top_k) {
            let destination = if loads[requested_expert] < capacity {
                Some((requested_expert, false, false))
            } else {
                match input.overflow_policy {
                    OverflowPolicy::Drop => None,
                    OverflowPolicy::Overflow => Some((requested_expert, false, true)),
                    OverflowPolicy::Reroute => token
                        .expert_order
                        .iter()
                        .skip(input.top_k)
                        .copied()
                        .find(|&expert| loads[expert] < capacity)
                        .map(|expert| (expert, true, false)),
                }
            };
            let Some((expert, rerouted, overflowed)) = destination else {
                dropped_assignments += 1;
                continue;
            };
            loads[expert] = loads[expert]
                .checked_add(1)
                .ok_or_else(|| "expert load exceeds usize".to_string())?;
            accepted_assignments += 1;
            accepted_for_token += 1;
            rerouted_assignments += usize::from(rerouted);
            overflow_assignments += usize::from(overflowed);
            let target_rank = input.expert_ranks[expert];
            if target_rank != token.source_rank {
                let source = &mut rank_traffic[token.source_rank];
                source.send_assignments += 1;
                source.send_bytes = source
                    .send_bytes
                    .checked_add(input.hidden_size_bytes)
                    .ok_or_else(|| "rank send byte count exceeds u64".to_string())?;
                let target = &mut rank_traffic[target_rank];
                target.receive_assignments += 1;
                target.receive_bytes = target
                    .receive_bytes
                    .checked_add(input.hidden_size_bytes)
                    .ok_or_else(|| "rank receive byte count exceeds u64".to_string())?;
            }
        }
        if accepted_for_token > 0 {
            retained_tokens += 1;
        }
    }

    let padding_waste_slots = capacity
        .checked_mul(input.experts)
        .ok_or_else(|| "total expert capacity exceeds usize".to_string())?
        .saturating_sub(loads.iter().map(|&n| n.min(capacity)).sum());
    let all_to_all_bytes = rank_traffic.iter().try_fold(0u64, |sum, rank| {
        sum.checked_add(rank.send_bytes)
            .ok_or_else(|| "all-to-all byte count exceeds u64".to_string())
    })?;
    let metrics = Metrics {
        tokens: token_count,
        requested_assignments,
        accepted_assignments,
        dropped_assignments,
        rerouted_assignments,
        overflow_assignments,
        retained_tokens,
        expert_utilization: loads
            .iter()
            .map(|&load| {
                if capacity == 0 {
                    0.0
                } else {
                    load as f64 / capacity as f64
                }
            })
            .collect(),
        expert_loads: loads,
        padding_waste_slots,
        rank_traffic,
        all_to_all_bytes,
    };
    Ok(Report {
        schema_version: 1,
        capacity_per_expert: capacity,
        metrics,
    })
}
