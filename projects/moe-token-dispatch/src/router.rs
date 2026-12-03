use std::error::Error;
use std::fmt;

/// Determines which logits contribute to the gate denominator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GateNormalization {
    /// Normalize the selected top-k logits so their weights sum to one before capacity is applied.
    SelectedSoftmax,
    /// Normalize over every expert and retain only selected experts' probabilities.
    FullSoftmax,
}

/// Controls what happens when a selected route exceeds its expert's capacity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverflowPolicy {
    /// Fail the entire routing operation on the first overflowing route.
    Reject,
    /// Omit only overflowing routes and continue routing later assignments.
    Drop,
}

/// Configuration for top-k routing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouterConfig {
    pub experts: usize,
    pub top_k: usize,
    pub capacities: Vec<usize>,
    pub normalization: GateNormalization,
    pub overflow_policy: OverflowPolicy,
}

/// One accepted token-to-expert assignment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Route {
    pub token_index: usize,
    pub expert_index: usize,
    pub weight: f32,
}

/// Accepted assignments in token-major order, with capacities and dropped routes observable.
#[derive(Clone, Debug, PartialEq)]
pub struct RoutedBatch {
    pub token_count: usize,
    pub expert_count: usize,
    pub top_k: usize,
    pub assignments: Vec<Route>,
    pub counts_by_expert: Vec<usize>,
    pub dropped_routes: usize,
    pub normalization: GateNormalization,
    pub overflow_policy: OverflowPolicy,
}

/// An input, configuration, or capacity error encountered while routing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RouteError {
    InvalidConfig(&'static str),
    ShapeOverflow,
    ShapeMismatch {
        expected: usize,
        actual: usize,
    },
    NonFiniteLogit {
        token_index: usize,
        expert_index: usize,
    },
    CapacityExceeded {
        token_index: usize,
        expert_index: usize,
        capacity: usize,
    },
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid router configuration: {message}"),
            Self::ShapeOverflow => write!(f, "token-by-expert shape overflows usize"),
            Self::ShapeMismatch { expected, actual } => {
                write!(f, "logit count mismatch: expected {expected}, got {actual}")
            }
            Self::NonFiniteLogit {
                token_index,
                expert_index,
            } => write!(
                f,
                "non-finite logit at token {token_index}, expert {expert_index}"
            ),
            Self::CapacityExceeded {
                token_index,
                expert_index,
                capacity,
            } => write!(
                f,
                "token {token_index} exceeds capacity {capacity} for expert {expert_index}"
            ),
        }
    }
}

impl Error for RouteError {}

/// Routes row-major token-by-expert logits with deterministic top-k selection.
///
/// Ties are resolved by lower expert index. Capacities are applied in token order and, within a
/// token, in descending logit order. Gate weights are computed before capacities are applied, so
/// dropped assignments do not cause surviving weights to be renormalized.
pub fn route_tokens(
    logits: &[f32],
    token_count: usize,
    config: &RouterConfig,
) -> Result<RoutedBatch, RouteError> {
    if config.experts == 0 {
        return Err(RouteError::InvalidConfig("experts must be nonzero"));
    }
    if config.top_k == 0 || config.top_k > config.experts {
        return Err(RouteError::InvalidConfig(
            "top_k must be between one and experts",
        ));
    }
    if config.capacities.len() != config.experts {
        return Err(RouteError::InvalidConfig(
            "capacity count must match experts",
        ));
    }

    let expected = token_count
        .checked_mul(config.experts)
        .ok_or(RouteError::ShapeOverflow)?;
    if logits.len() != expected {
        return Err(RouteError::ShapeMismatch {
            expected,
            actual: logits.len(),
        });
    }

    for (flat_index, &logit) in logits.iter().enumerate() {
        if !logit.is_finite() {
            return Err(RouteError::NonFiniteLogit {
                token_index: flat_index / config.experts,
                expert_index: flat_index % config.experts,
            });
        }
    }

    let mut assignments = Vec::new();
    let mut counts_by_expert = vec![0; config.experts];
    let mut dropped_routes = 0;
    let mut selected_experts = Vec::with_capacity(config.top_k);

    for token_index in 0..token_count {
        let row_start = token_index * config.experts;
        let row = &logits[row_start..row_start + config.experts];
        selected_experts.clear();
        for expert_index in 0..config.experts {
            let insertion_index = selected_experts
                .iter()
                .position(|&selected| {
                    row[expert_index] > row[selected]
                        || (row[expert_index] == row[selected] && expert_index < selected)
                })
                .unwrap_or(selected_experts.len());
            if selected_experts.len() < config.top_k {
                selected_experts.insert(insertion_index, expert_index);
            } else if insertion_index < config.top_k {
                selected_experts.pop();
                selected_experts.insert(insertion_index, expert_index);
            }
        }

        let (normalization_max, normalization_sum) = match config.normalization {
            GateNormalization::SelectedSoftmax => {
                let max = selected_experts
                    .iter()
                    .map(|&expert| f64::from(row[expert]))
                    .fold(f64::NEG_INFINITY, f64::max);
                let sum = selected_experts
                    .iter()
                    .map(|&expert| (f64::from(row[expert]) - max).exp())
                    .sum::<f64>();
                (max, sum)
            }
            GateNormalization::FullSoftmax => {
                let max = row
                    .iter()
                    .map(|&logit| f64::from(logit))
                    .fold(f64::NEG_INFINITY, f64::max);
                let sum = row
                    .iter()
                    .map(|&logit| (f64::from(logit) - max).exp())
                    .sum::<f64>();
                (max, sum)
            }
        };

        for &expert_index in &selected_experts {
            let weight = ((f64::from(row[expert_index]) - normalization_max).exp()
                / normalization_sum) as f32;
            if counts_by_expert[expert_index] == config.capacities[expert_index] {
                match config.overflow_policy {
                    OverflowPolicy::Reject => {
                        return Err(RouteError::CapacityExceeded {
                            token_index,
                            expert_index,
                            capacity: config.capacities[expert_index],
                        });
                    }
                    OverflowPolicy::Drop => {
                        dropped_routes += 1;
                        continue;
                    }
                }
            }

            assignments.push(Route {
                token_index,
                expert_index,
                weight,
            });
            counts_by_expert[expert_index] += 1;
        }
    }

    Ok(RoutedBatch {
        token_count,
        expert_count: config.experts,
        top_k: config.top_k,
        assignments,
        counts_by_expert,
        dropped_routes,
        normalization: config.normalization,
        overflow_policy: config.overflow_policy,
    })
}
