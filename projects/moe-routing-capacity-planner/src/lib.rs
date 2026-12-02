use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub id: usize,
    /// Experts in descending preference order; generated workloads use a full permutation.
    pub preferences: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkloadConfig {
    pub tokens: usize,
    pub experts: usize,
    pub top_k: usize,
    pub seed: u64,
    /// Probability mass concentrated on a small hot-expert set, in [0, 1].
    pub skew: f64,
    /// Fraction of tokens in each burst that use a rotating hot expert, in [0, 1].
    pub burstiness: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingPolicy {
    TokenChoice,
    ExpertChoice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    Drop,
    Reroute,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SimulationConfig {
    pub experts: usize,
    pub top_k: usize,
    pub capacity_factor: f64,
    pub routing_policy: RoutingPolicy,
    pub overflow_policy: OverflowPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlannerError {
    InvalidConfig(&'static str),
    InvalidToken { token: usize, reason: &'static str },
}

impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(reason) => write!(f, "invalid configuration: {reason}"),
            Self::InvalidToken { token, reason } => write!(f, "invalid token {token}: {reason}"),
        }
    }
}

impl std::error::Error for PlannerError {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    pub tokens: usize,
    pub experts: usize,
    pub top_k: usize,
    pub capacity_per_expert: usize,
    pub offered_assignments: usize,
    pub accepted_assignments: usize,
    pub dropped_assignments: usize,
    pub rerouted_assignments: usize,
    pub tokens_with_no_assignment: usize,
    pub expert_loads: Vec<usize>,
    pub total_capacity: usize,
    pub unused_capacity: usize,
    pub padding_waste: usize,
    pub capacity_utilization: f64,
    pub load_imbalance_cv: f64,
}

#[derive(Clone, Copy)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / ((1_u64 << 53) as f64)
    }
}

fn validate_workload_config(config: &WorkloadConfig) -> Result<(), PlannerError> {
    if config.experts == 0 {
        return Err(PlannerError::InvalidConfig("experts must be positive"));
    }
    if config.top_k == 0 || config.top_k > config.experts {
        return Err(PlannerError::InvalidConfig("top_k must be in 1..=experts"));
    }
    if !config.skew.is_finite() || !(0.0..=1.0).contains(&config.skew) {
        return Err(PlannerError::InvalidConfig(
            "skew must be finite and in [0, 1]",
        ));
    }
    if !config.burstiness.is_finite() || !(0.0..=1.0).contains(&config.burstiness) {
        return Err(PlannerError::InvalidConfig(
            "burstiness must be finite and in [0, 1]",
        ));
    }
    Ok(())
}

/// Produce reproducible preference rankings. Skew favors a stable hot set; burstiness
/// temporarily favors one rotating expert in blocks of 32 tokens.
pub fn generate_workload(config: &WorkloadConfig) -> Result<Vec<Token>, PlannerError> {
    validate_workload_config(config)?;
    let mut rng = SplitMix64(config.seed);
    let hot_count = config
        .experts
        .min(((config.experts as f64 * 0.1).ceil() as usize).max(1));
    let mut tokens = Vec::with_capacity(config.tokens);
    for id in 0..config.tokens {
        let burst_expert = (id / 32) % config.experts;
        let mut weights = vec![1.0; config.experts];
        for weight in weights.iter_mut().take(hot_count) {
            *weight += config.skew * config.experts as f64;
        }
        if config.burstiness > 0.0 {
            weights[burst_expert] += config.burstiness * config.experts as f64 * 2.0;
        }
        let mut keys: Vec<(f64, usize)> = weights
            .iter()
            .enumerate()
            .map(|(expert, weight)| {
                let sample = rng.unit().max(f64::MIN_POSITIVE);
                (-sample.ln() / weight, expert)
            })
            .collect();
        keys.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        tokens.push(Token {
            id,
            preferences: keys.into_iter().map(|(_, expert)| expert).collect(),
        });
    }
    Ok(tokens)
}

fn validate_simulation(tokens: &[Token], config: &SimulationConfig) -> Result<(), PlannerError> {
    if config.experts == 0 {
        return Err(PlannerError::InvalidConfig("experts must be positive"));
    }
    if config.top_k == 0 || config.top_k > config.experts {
        return Err(PlannerError::InvalidConfig("top_k must be in 1..=experts"));
    }
    if !config.capacity_factor.is_finite() || config.capacity_factor < 0.0 {
        return Err(PlannerError::InvalidConfig(
            "capacity_factor must be finite and nonnegative",
        ));
    }
    for token in tokens {
        if token.preferences.len() != config.experts {
            return Err(PlannerError::InvalidToken {
                token: token.id,
                reason: "preference list must contain every expert",
            });
        }
        let mut seen = vec![false; config.experts];
        for &expert in &token.preferences {
            if expert >= config.experts || seen[expert] {
                return Err(PlannerError::InvalidToken {
                    token: token.id,
                    reason: "preferences must be a permutation of expert indices",
                });
            }
            seen[expert] = true;
        }
    }
    Ok(())
}

/// Simulate capacity-limited routing. Capacity is ceil(factor * tokens * top_k / experts).
pub fn simulate(tokens: &[Token], config: &SimulationConfig) -> Result<Metrics, PlannerError> {
    validate_simulation(tokens, config)?;
    let offered = tokens.len().saturating_mul(config.top_k);
    let raw_capacity = config.capacity_factor * offered as f64 / config.experts as f64;
    if raw_capacity.ceil() > usize::MAX as f64 {
        return Err(PlannerError::InvalidConfig(
            "capacity exceeds platform limits",
        ));
    }
    let capacity = raw_capacity.ceil() as usize;
    let mut loads = vec![0_usize; config.experts];
    let mut accepted = 0_usize;
    let mut rerouted = 0_usize;
    let mut unassigned = vec![true; tokens.len()];

    match config.routing_policy {
        RoutingPolicy::TokenChoice => {
            for (index, token) in tokens.iter().enumerate() {
                let mut assigned = vec![false; config.experts];
                for &expert in token.preferences.iter().take(config.top_k) {
                    if loads[expert] < capacity {
                        loads[expert] += 1;
                        accepted += 1;
                        assigned[expert] = true;
                        unassigned[index] = false;
                    } else if config.overflow_policy == OverflowPolicy::Reroute {
                        if let Some(&target) = token
                            .preferences
                            .iter()
                            .find(|&&candidate| !assigned[candidate] && loads[candidate] < capacity)
                        {
                            loads[target] += 1;
                            accepted += 1;
                            rerouted += 1;
                            assigned[target] = true;
                            unassigned[index] = false;
                        }
                    }
                }
            }
        }
        RoutingPolicy::ExpertChoice => {
            let mut candidates = Vec::with_capacity(tokens.len().saturating_mul(config.experts));
            for (token_index, token) in tokens.iter().enumerate() {
                for (rank, &expert) in token.preferences.iter().enumerate() {
                    candidates.push((rank, token_index, expert));
                }
            }
            candidates.sort_unstable();
            let mut token_loads = vec![0_usize; tokens.len()];
            for (rank, token_index, expert) in candidates {
                if config.overflow_policy == OverflowPolicy::Drop && rank >= config.top_k {
                    continue;
                }
                if loads[expert] < capacity && token_loads[token_index] < config.top_k {
                    loads[expert] += 1;
                    token_loads[token_index] += 1;
                    accepted += 1;
                    if rank >= config.top_k {
                        rerouted += 1;
                    }
                    unassigned[token_index] = false;
                }
            }
        }
    }

    let total_capacity = capacity.saturating_mul(config.experts);
    let unused_capacity = total_capacity.saturating_sub(accepted);
    let dropped = offered.saturating_sub(accepted);
    let mean = if config.experts == 0 {
        0.0
    } else {
        accepted as f64 / config.experts as f64
    };
    let variance = if config.experts == 0 {
        0.0
    } else {
        loads
            .iter()
            .map(|&load| (load as f64 - mean).powi(2))
            .sum::<f64>()
            / config.experts as f64
    };
    let cv = if mean == 0.0 {
        0.0
    } else {
        variance.sqrt() / mean
    };
    Ok(Metrics {
        tokens: tokens.len(),
        experts: config.experts,
        top_k: config.top_k,
        capacity_per_expert: capacity,
        offered_assignments: offered,
        accepted_assignments: accepted,
        dropped_assignments: dropped,
        rerouted_assignments: rerouted,
        tokens_with_no_assignment: unassigned.into_iter().filter(|&empty| empty).count(),
        expert_loads: loads,
        total_capacity,
        unused_capacity,
        padding_waste: unused_capacity,
        capacity_utilization: if total_capacity == 0 {
            0.0
        } else {
            accepted as f64 / total_capacity as f64
        },
        load_imbalance_cv: cv,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(id: usize, preferences: &[usize]) -> Token {
        Token {
            id,
            preferences: preferences.to_vec(),
        }
    }
    fn config(factor: f64, policy: RoutingPolicy, overflow: OverflowPolicy) -> SimulationConfig {
        SimulationConfig {
            experts: 2,
            top_k: 1,
            capacity_factor: factor,
            routing_policy: policy,
            overflow_policy: overflow,
        }
    }

    #[test]
    fn seeded_workload_and_metrics_are_reproducible() {
        let workload = WorkloadConfig {
            tokens: 128,
            experts: 4,
            top_k: 2,
            seed: 99,
            skew: 0.7,
            burstiness: 0.5,
        };
        let first = generate_workload(&workload).unwrap();
        assert_eq!(first, generate_workload(&workload).unwrap());
        let sim = SimulationConfig {
            experts: 4,
            top_k: 2,
            capacity_factor: 1.2,
            routing_policy: RoutingPolicy::TokenChoice,
            overflow_policy: OverflowPolicy::Reroute,
        };
        assert_eq!(
            simulate(&first, &sim).unwrap(),
            simulate(&first, &sim).unwrap()
        );
    }

    #[test]
    fn drop_and_reroute_account_for_exact_overflow() {
        let input = vec![token(0, &[0, 1]), token(1, &[0, 1]), token(2, &[0, 1])];
        let dropped = simulate(
            &input,
            &config(0.5, RoutingPolicy::TokenChoice, OverflowPolicy::Drop),
        )
        .unwrap();
        assert_eq!(dropped.capacity_per_expert, 1);
        assert_eq!(dropped.offered_assignments, 3);
        assert_eq!(dropped.accepted_assignments, 1);
        assert_eq!(dropped.dropped_assignments, 2);
        assert_eq!(dropped.tokens_with_no_assignment, 2);
        assert_eq!(
            dropped.expert_loads.iter().sum::<usize>(),
            dropped.accepted_assignments
        );
        assert_eq!(
            dropped.accepted_assignments + dropped.dropped_assignments,
            dropped.offered_assignments
        );

        let rerouted = simulate(
            &input,
            &config(0.5, RoutingPolicy::TokenChoice, OverflowPolicy::Reroute),
        )
        .unwrap();
        assert_eq!(rerouted.accepted_assignments, 2);
        assert_eq!(rerouted.rerouted_assignments, 1);
        assert_eq!(rerouted.dropped_assignments, 1);
        assert_eq!(rerouted.expert_loads, vec![1, 1]);
    }

    #[test]
    fn expert_choice_uses_per_expert_caps_and_empty_input_is_safe() {
        let input = vec![token(0, &[0, 1]), token(1, &[0, 1]), token(2, &[1, 0])];
        let result = simulate(
            &input,
            &config(0.5, RoutingPolicy::ExpertChoice, OverflowPolicy::Drop),
        )
        .unwrap();
        assert_eq!(result.expert_loads, vec![1, 1]);
        assert_eq!(result.accepted_assignments, 2);
        let empty = simulate(
            &[],
            &config(1.0, RoutingPolicy::TokenChoice, OverflowPolicy::Drop),
        )
        .unwrap();
        assert_eq!(empty.capacity_utilization, 0.0);
        assert_eq!(empty.load_imbalance_cv, 0.0);
    }
}
