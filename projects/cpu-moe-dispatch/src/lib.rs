use std::error::Error;
use std::fmt::{self, Display, Formatter};

/// Deterministic behavior when selected routes exceed an expert's capacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverflowPolicy {
    /// Admit candidates in token order, then top-k rank order; reject the rest.
    DropByTokenOrder,
    /// Per expert, keep the largest original top-k gate weights. Equal weights
    /// are resolved by token index and then top-k rank.
    KeepHighestWeight,
    /// Replace a full top-k choice with the next available expert in that
    /// token's complete preference ranking, up to `top_k` accepted routes.
    RerouteToNextBest,
    /// Return an error if any expert receives more than its capacity.
    Error,
}

#[derive(Clone, Copy, Debug)]
pub struct RoutingConfig {
    pub top_k: usize,
    pub capacity_factor: f32,
    pub overflow_policy: OverflowPolicy,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PackedRoute {
    pub token_index: usize,
    pub expert_index: usize,
    /// Position in the token's preference ranking. Under rerouting this can
    /// be greater than or equal to the requested `top_k`.
    pub top_k_rank: usize,
    pub logit: f32,
    /// Softmax gate weight, normalized over this token's accepted routes.
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RejectedRoute {
    pub token_index: usize,
    pub expert_index: usize,
    pub top_k_rank: usize,
    pub logit: f32,
}

/// Sparse dispatch metadata. `packed_routes[start..end]` belongs to expert e,
/// where `start = expert_offsets[e]` and `end = expert_offsets[e + 1]`.
/// `inverse_routes[token]` contains indices into `packed_routes`, sorted by
/// preference rank. No token-by-expert dispatch matrix is allocated.
#[derive(Clone, Debug, PartialEq)]
pub struct RoutingPlan {
    pub token_count: usize,
    pub expert_count: usize,
    pub top_k: usize,
    pub capacity_per_expert: usize,
    pub expert_offsets: Vec<usize>,
    pub packed_routes: Vec<PackedRoute>,
    pub inverse_routes: Vec<Vec<usize>>,
    pub rejected_routes: Vec<RejectedRoute>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DispatchError {
    NoExperts,
    InvalidTopK {
        top_k: usize,
        expert_count: usize,
    },
    InvalidCapacityFactor,
    CapacityArithmeticOverflow,
    RaggedLogits {
        token_index: usize,
        expected: usize,
        actual: usize,
    },
    NonFiniteLogit {
        token_index: usize,
        expert_index: usize,
    },
    CapacityExceeded {
        expert_index: usize,
        observed: usize,
        capacity: usize,
    },
    InvalidLayerDimensions,
    LayerWeightCount {
        expected: usize,
        actual: usize,
    },
    LayerBiasCount {
        expected: usize,
        actual: usize,
    },
    NonFiniteLayerParameter,
    IncompatibleMlpLayers,
    TokenCountMismatch {
        expected: usize,
        actual: usize,
    },
    InputDimensionMismatch {
        token_index: usize,
        expected: usize,
        actual: usize,
    },
    NonFiniteInput {
        token_index: usize,
    },
    ExpertCountMismatch {
        expected: usize,
        actual: usize,
    },
    ExpertInputDimensionMismatch {
        expert_index: usize,
        expected: usize,
        actual: usize,
    },
    ExpertOutputDimensionMismatch {
        expert_index: usize,
        expected: usize,
        actual: usize,
    },
    NonFiniteExecutionValue,
    InvalidPlan(&'static str),
    TemporarySizeOverflow,
}

impl Display for DispatchError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoExperts => write!(f, "expert_count must be greater than zero"),
            Self::InvalidTopK {
                top_k,
                expert_count,
            } => write!(f, "top_k must be in 1..={expert_count}, got {top_k}"),
            Self::InvalidCapacityFactor => {
                write!(f, "capacity_factor must be finite and non-negative")
            }
            Self::CapacityArithmeticOverflow => {
                write!(f, "capacity calculation overflows usize")
            }
            Self::RaggedLogits {
                token_index,
                expected,
                actual,
            } => write!(
                f,
                "token {token_index} has {actual} logits; expected {expected}"
            ),
            Self::NonFiniteLogit {
                token_index,
                expert_index,
            } => write!(
                f,
                "non-finite logit at token {token_index}, expert {expert_index}"
            ),
            Self::CapacityExceeded {
                expert_index,
                observed,
                capacity,
            } => write!(
                f,
                "expert {expert_index} received {observed} routes above capacity {capacity}"
            ),
            Self::InvalidLayerDimensions => {
                write!(f, "dense layer dimensions must be greater than zero")
            }
            Self::LayerWeightCount { expected, actual } => {
                write!(f, "layer has {actual} weights; expected {expected}")
            }
            Self::LayerBiasCount { expected, actual } => {
                write!(f, "layer has {actual} biases; expected {expected}")
            }
            Self::NonFiniteLayerParameter => {
                write!(f, "dense layer parameters must be finite")
            }
            Self::IncompatibleMlpLayers => write!(
                f,
                "MLP second layer input dimension must match first layer output"
            ),
            Self::TokenCountMismatch { expected, actual } => {
                write!(f, "received {actual} tokens; expected {expected}")
            }
            Self::InputDimensionMismatch {
                token_index,
                expected,
                actual,
            } => write!(
                f,
                "token {token_index} has input dimension {actual}; expected {expected}"
            ),
            Self::NonFiniteInput { token_index } => {
                write!(f, "token {token_index} contains a non-finite input")
            }
            Self::ExpertCountMismatch { expected, actual } => {
                write!(f, "received {actual} experts; expected {expected}")
            }
            Self::ExpertInputDimensionMismatch {
                expert_index,
                expected,
                actual,
            } => write!(
                f,
                "expert {expert_index} expects input dimension {expected}; got {actual}"
            ),
            Self::ExpertOutputDimensionMismatch {
                expert_index,
                expected,
                actual,
            } => write!(
                f,
                "expert {expert_index} outputs dimension {actual}; expected {expected}"
            ),
            Self::NonFiniteExecutionValue => {
                write!(f, "execution produced a non-finite value")
            }
            Self::InvalidPlan(reason) => write!(f, "invalid routing plan: {reason}"),
            Self::TemporarySizeOverflow => write!(f, "temporary buffer size overflows usize"),
        }
    }
}

impl Error for DispatchError {}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    token_index: usize,
    expert_index: usize,
    rank: usize,
    logit: f32,
    gate_weight: f64,
}

/// Select and pack routes with O(tokens * top_k) persistent routing metadata.
/// Capacity is `ceil(capacity_factor * tokens * top_k / expert_count)`.
/// Accepted gates are re-normalized after capacity handling, so routes dropped
/// by capacity do not reduce the weight sum of a token's surviving routes.
pub fn route_and_pack(
    logits: &[Vec<f32>],
    expert_count: usize,
    config: RoutingConfig,
) -> Result<RoutingPlan, DispatchError> {
    if expert_count == 0 {
        return Err(DispatchError::NoExperts);
    }
    if config.top_k == 0 || config.top_k > expert_count {
        return Err(DispatchError::InvalidTopK {
            top_k: config.top_k,
            expert_count,
        });
    }
    if !config.capacity_factor.is_finite() || config.capacity_factor < 0.0 {
        return Err(DispatchError::InvalidCapacityFactor);
    }

    let token_count = logits.len();
    let capacity = compute_capacity(
        token_count,
        config.top_k,
        expert_count,
        config.capacity_factor,
    )?;
    let selected_count = token_count
        .checked_mul(config.top_k)
        .ok_or(DispatchError::CapacityArithmeticOverflow)?;
    let mut candidates = Vec::with_capacity(selected_count);
    let mut rejected_routes = Vec::new();

    let accepted_mask = match config.overflow_policy {
        OverflowPolicy::RerouteToNextBest => {
            let mut counts = vec![0usize; expert_count];
            for (token_index, row) in logits.iter().enumerate() {
                validate_logit_row(row, token_index, expert_count)?;
                let ranked = rank_experts(row);
                let mut accepted_for_token = 0;
                for (rank, (expert_index, logit)) in ranked.into_iter().enumerate() {
                    if counts[expert_index] < capacity {
                        counts[expert_index] += 1;
                        candidates.push(Candidate {
                            token_index,
                            expert_index,
                            rank,
                            logit,
                            gate_weight: 0.0,
                        });
                        accepted_for_token += 1;
                        if accepted_for_token == config.top_k {
                            break;
                        }
                    } else if rank < config.top_k {
                        rejected_routes.push(RejectedRoute {
                            token_index,
                            expert_index,
                            top_k_rank: rank,
                            logit,
                        });
                    }
                }
            }
            vec![true; candidates.len()]
        }
        _ => {
            for (token_index, row) in logits.iter().enumerate() {
                validate_logit_row(row, token_index, expert_count)?;
                let ranked = rank_experts(row);
                let selected = &ranked[..config.top_k];
                let gate_weights = softmax_f64(selected.iter().map(|(_, logit)| *logit));
                for (rank, ((expert_index, logit), gate_weight)) in
                    selected.iter().copied().zip(gate_weights).enumerate()
                {
                    candidates.push(Candidate {
                        token_index,
                        expert_index,
                        rank,
                        logit,
                        gate_weight,
                    });
                }
            }
            apply_capacity_policy(
                &candidates,
                expert_count,
                capacity,
                config.overflow_policy,
                &mut rejected_routes,
            )?
        }
    };

    let accepted_candidates = candidates
        .into_iter()
        .zip(accepted_mask)
        .filter_map(|(candidate, accepted)| accepted.then_some(candidate));

    pack_candidates(
        accepted_candidates,
        rejected_routes,
        token_count,
        expert_count,
        config.top_k,
        capacity,
    )
}

fn validate_logit_row(
    row: &[f32],
    token_index: usize,
    expert_count: usize,
) -> Result<(), DispatchError> {
    if row.len() != expert_count {
        return Err(DispatchError::RaggedLogits {
            token_index,
            expected: expert_count,
            actual: row.len(),
        });
    }
    if let Some(expert_index) = row.iter().position(|logit| !logit.is_finite()) {
        return Err(DispatchError::NonFiniteLogit {
            token_index,
            expert_index,
        });
    }
    Ok(())
}

fn rank_experts(row: &[f32]) -> Vec<(usize, f32)> {
    let mut ranked: Vec<_> = row.iter().copied().enumerate().collect();
    ranked.sort_by(|(left_expert, left_logit), (right_expert, right_logit)| {
        if left_logit == right_logit {
            left_expert.cmp(right_expert)
        } else {
            right_logit.total_cmp(left_logit)
        }
    });
    ranked
}

fn softmax_f64(logits: impl Iterator<Item = f32>) -> Vec<f64> {
    let values: Vec<_> = logits.collect();
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max) as f64;
    let exps: Vec<_> = values
        .iter()
        .map(|value| ((*value as f64) - max).exp())
        .collect();
    let sum: f64 = exps.iter().sum();
    exps.into_iter().map(|value| value / sum).collect()
}

fn compute_capacity(
    token_count: usize,
    top_k: usize,
    expert_count: usize,
    capacity_factor: f32,
) -> Result<usize, DispatchError> {
    let total_routes = token_count
        .checked_mul(top_k)
        .ok_or(DispatchError::CapacityArithmeticOverflow)?;
    let scaled = (capacity_factor as f64) * (total_routes as f64) / (expert_count as f64);
    let rounded = scaled.ceil();
    let usize_limit = 2.0f64.powi(usize::BITS as i32);
    if !rounded.is_finite() || rounded >= usize_limit {
        return Err(DispatchError::CapacityArithmeticOverflow);
    }
    Ok(rounded as usize)
}

fn apply_capacity_policy(
    candidates: &[Candidate],
    expert_count: usize,
    capacity: usize,
    policy: OverflowPolicy,
    rejected: &mut Vec<RejectedRoute>,
) -> Result<Vec<bool>, DispatchError> {
    let mut accepted = vec![false; candidates.len()];
    let mut counts = vec![0usize; expert_count];
    for candidate in candidates {
        counts[candidate.expert_index] += 1;
    }

    if policy == OverflowPolicy::Error {
        for (expert_index, &observed) in counts.iter().enumerate() {
            if observed > capacity {
                return Err(DispatchError::CapacityExceeded {
                    expert_index,
                    observed,
                    capacity,
                });
            }
        }
        accepted.fill(true);
        return Ok(accepted);
    }

    match policy {
        OverflowPolicy::DropByTokenOrder => {
            counts.fill(0);
            for (candidate_index, candidate) in candidates.iter().enumerate() {
                let count = &mut counts[candidate.expert_index];
                if *count < capacity {
                    *count += 1;
                    accepted[candidate_index] = true;
                }
            }
        }
        OverflowPolicy::KeepHighestWeight => {
            let mut priority_order: Vec<usize> = (0..candidates.len()).collect();
            priority_order.sort_by(|left_index, right_index| {
                let left = candidates[*left_index];
                let right = candidates[*right_index];
                left.expert_index
                    .cmp(&right.expert_index)
                    .then_with(|| right.gate_weight.total_cmp(&left.gate_weight))
                    .then_with(|| left.token_index.cmp(&right.token_index))
                    .then_with(|| left.rank.cmp(&right.rank))
            });
            counts.fill(0);
            for candidate_index in priority_order {
                let expert_index = candidates[candidate_index].expert_index;
                let count = &mut counts[expert_index];
                if *count < capacity {
                    *count += 1;
                    accepted[candidate_index] = true;
                }
            }
        }
        OverflowPolicy::RerouteToNextBest | OverflowPolicy::Error => unreachable!(),
    }

    for index in 0..candidates.len() {
        if !accepted[index] {
            let candidate = candidates[index];
            rejected.push(RejectedRoute {
                token_index: candidate.token_index,
                expert_index: candidate.expert_index,
                top_k_rank: candidate.rank,
                logit: candidate.logit,
            });
        }
    }
    Ok(accepted)
}

fn pack_candidates(
    candidates: impl Iterator<Item = Candidate>,
    rejected_routes: Vec<RejectedRoute>,
    token_count: usize,
    expert_count: usize,
    top_k: usize,
    capacity: usize,
) -> Result<RoutingPlan, DispatchError> {
    let accepted: Vec<Candidate> = candidates.collect();
    let mut expert_counts = vec![0usize; expert_count];
    let mut token_max = vec![f32::NEG_INFINITY; token_count];
    for candidate in &accepted {
        expert_counts[candidate.expert_index] += 1;
        token_max[candidate.token_index] = token_max[candidate.token_index].max(candidate.logit);
    }

    let mut token_exp_sums = vec![0.0f64; token_count];
    for candidate in &accepted {
        token_exp_sums[candidate.token_index] +=
            ((candidate.logit as f64) - (token_max[candidate.token_index] as f64)).exp();
    }

    let offset_count = expert_count
        .checked_add(1)
        .ok_or(DispatchError::CapacityArithmeticOverflow)?;
    let mut expert_offsets = Vec::with_capacity(offset_count);
    expert_offsets.push(0usize);
    for &count in &expert_counts {
        let next = expert_offsets
            .last()
            .copied()
            .unwrap_or_default()
            .checked_add(count)
            .ok_or(DispatchError::CapacityArithmeticOverflow)?;
        expert_offsets.push(next);
    }

    let route_count = expert_offsets[expert_count];
    let placeholder = PackedRoute {
        token_index: 0,
        expert_index: 0,
        top_k_rank: 0,
        logit: 0.0,
        weight: 0.0,
    };
    let mut packed_routes = vec![placeholder; route_count];
    let mut expert_cursors = expert_offsets[..expert_count].to_vec();
    let mut inverse_routes = vec![Vec::new(); token_count];
    for candidate in accepted {
        let token_index = candidate.token_index;
        let expert_index = candidate.expert_index;
        let packed_index = expert_cursors[expert_index];
        expert_cursors[expert_index] += 1;
        let weight = (((candidate.logit as f64) - (token_max[token_index] as f64)).exp()
            / token_exp_sums[token_index]) as f32;
        packed_routes[packed_index] = PackedRoute {
            token_index,
            expert_index,
            top_k_rank: candidate.rank,
            logit: candidate.logit,
            weight,
        };
        inverse_routes[token_index].push(packed_index);
    }

    let plan = RoutingPlan {
        token_count,
        expert_count,
        top_k,
        capacity_per_expert: capacity,
        expert_offsets,
        packed_routes,
        inverse_routes,
        rejected_routes,
    };
    plan.validate()?;
    Ok(plan)
}

impl RoutingPlan {
    /// Validate prefix ranges, inverse metadata, capacity, and per-token gates.
    pub fn validate(&self) -> Result<(), DispatchError> {
        if self.expert_count == 0 || self.top_k == 0 || self.top_k > self.expert_count {
            return Err(DispatchError::InvalidPlan("invalid expert or top-k count"));
        }
        if self.expert_offsets.len() != self.expert_count + 1
            || self.expert_offsets.first() != Some(&0)
            || self.expert_offsets.last() != Some(&self.packed_routes.len())
        {
            return Err(DispatchError::InvalidPlan(
                "malformed expert prefix offsets",
            ));
        }
        if self.inverse_routes.len() != self.token_count {
            return Err(DispatchError::InvalidPlan(
                "inverse metadata token count mismatch",
            ));
        }

        let mut route_visits = vec![0u8; self.packed_routes.len()];
        let mut token_weight_sums = vec![0.0f64; self.token_count];
        let mut token_experts = vec![Vec::new(); self.token_count];
        for expert_index in 0..self.expert_count {
            let start = self.expert_offsets[expert_index];
            let end = self.expert_offsets[expert_index + 1];
            if start > end || end > self.packed_routes.len() {
                return Err(DispatchError::InvalidPlan(
                    "non-monotonic expert prefix offsets",
                ));
            }
            if end - start > self.capacity_per_expert {
                return Err(DispatchError::InvalidPlan("expert capacity exceeded"));
            }
            for route in &self.packed_routes[start..end] {
                if route.expert_index != expert_index || route.token_index >= self.token_count {
                    return Err(DispatchError::InvalidPlan(
                        "route disagrees with expert range",
                    ));
                }
                if !route.weight.is_finite() || route.weight < 0.0 || !route.logit.is_finite() {
                    return Err(DispatchError::InvalidPlan("route has invalid gate values"));
                }
                token_weight_sums[route.token_index] += route.weight as f64;
                token_experts[route.token_index].push(route.expert_index);
            }
        }

        for (token_index, route_indices) in self.inverse_routes.iter().enumerate() {
            if route_indices.len() > self.top_k {
                return Err(DispatchError::InvalidPlan(
                    "token has more routes than top_k",
                ));
            }
            let mut previous_rank = None;
            for &route_index in route_indices {
                let Some(route) = self.packed_routes.get(route_index) else {
                    return Err(DispatchError::InvalidPlan(
                        "inverse route index is out of range",
                    ));
                };
                if route.token_index != token_index {
                    return Err(DispatchError::InvalidPlan("inverse route has wrong token"));
                }
                if previous_rank.is_some_and(|rank| rank >= route.top_k_rank) {
                    return Err(DispatchError::InvalidPlan(
                        "inverse routes are not rank ordered",
                    ));
                }
                previous_rank = Some(route.top_k_rank);
                route_visits[route_index] = route_visits[route_index].saturating_add(1);
            }
        }
        if route_visits.iter().any(|visits| *visits != 1) {
            return Err(DispatchError::InvalidPlan(
                "inverse metadata loses or duplicates a route",
            ));
        }
        for (token_index, experts) in token_experts.iter_mut().enumerate() {
            experts.sort_unstable();
            if experts.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(DispatchError::InvalidPlan(
                    "token has duplicate expert routes",
                ));
            }
            if !self.inverse_routes[token_index].is_empty()
                && (token_weight_sums[token_index] - 1.0).abs() > 1e-5
            {
                return Err(DispatchError::InvalidPlan(
                    "accepted token gates are not normalized",
                ));
            }
        }
        Ok(())
    }
}

/// A row-major affine transform. Weights use `[output][input]` layout.
#[derive(Clone, Debug, PartialEq)]
pub struct DenseLayer {
    input_dim: usize,
    output_dim: usize,
    weights: Vec<f32>,
    bias: Vec<f32>,
}

impl DenseLayer {
    pub fn new(
        input_dim: usize,
        output_dim: usize,
        weights: Vec<f32>,
        bias: Vec<f32>,
    ) -> Result<Self, DispatchError> {
        if input_dim == 0 || output_dim == 0 {
            return Err(DispatchError::InvalidLayerDimensions);
        }
        let expected_weights = input_dim
            .checked_mul(output_dim)
            .ok_or(DispatchError::TemporarySizeOverflow)?;
        if weights.len() != expected_weights {
            return Err(DispatchError::LayerWeightCount {
                expected: expected_weights,
                actual: weights.len(),
            });
        }
        if bias.len() != output_dim {
            return Err(DispatchError::LayerBiasCount {
                expected: output_dim,
                actual: bias.len(),
            });
        }
        if weights.iter().chain(&bias).any(|value| !value.is_finite()) {
            return Err(DispatchError::NonFiniteLayerParameter);
        }
        Ok(Self {
            input_dim,
            output_dim,
            weights,
            bias,
        })
    }

    pub fn input_dim(&self) -> usize {
        self.input_dim
    }

    pub fn output_dim(&self) -> usize {
        self.output_dim
    }

    pub fn weights(&self) -> &[f32] {
        &self.weights
    }

    pub fn bias(&self) -> &[f32] {
        &self.bias
    }

    fn apply(&self, input: &[f32]) -> Result<Vec<f32>, DispatchError> {
        let mut output = self.bias.clone();
        for (output_index, value) in output.iter_mut().enumerate() {
            let row_start = output_index * self.input_dim;
            for (input_index, input_value) in input.iter().enumerate() {
                *value += self.weights[row_start + input_index] * input_value;
            }
            if !value.is_finite() {
                return Err(DispatchError::NonFiniteExecutionValue);
            }
        }
        Ok(output)
    }
}

/// Two-layer expert MLP: affine + ReLU + affine.
#[derive(Clone, Debug, PartialEq)]
pub struct MlpExpert {
    first: DenseLayer,
    second: DenseLayer,
}

impl MlpExpert {
    pub fn new(first: DenseLayer, second: DenseLayer) -> Result<Self, DispatchError> {
        if first.output_dim != second.input_dim {
            return Err(DispatchError::IncompatibleMlpLayers);
        }
        Ok(Self { first, second })
    }

    pub fn input_dim(&self) -> usize {
        self.first.input_dim
    }

    pub fn output_dim(&self) -> usize {
        self.second.output_dim
    }

    pub fn first_layer(&self) -> &DenseLayer {
        &self.first
    }

    pub fn second_layer(&self) -> &DenseLayer {
        &self.second
    }

    fn forward(&self, input: &[f32]) -> Result<Vec<f32>, DispatchError> {
        let mut hidden = self.first.apply(input)?;
        for value in &mut hidden {
            *value = value.max(0.0);
        }
        self.second.apply(&hidden)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Execution {
    pub outputs: Vec<Vec<f32>>,
    /// Bytes in route-major packed input and route-major expert output buffers.
    /// The returned token output tensor is excluded.
    pub temporary_bytes: usize,
}

/// Pack inputs according to the expert-major prefix plan, run each expert, then
/// gather accepted route outputs by token and combine them with gate weights.
/// Empty expert ranges and tokens with no accepted routes naturally contribute
/// no values (a token with no routes returns a zero output vector).
pub fn execute_mlp(
    plan: &RoutingPlan,
    inputs: &[Vec<f32>],
    experts: &[MlpExpert],
) -> Result<Execution, DispatchError> {
    plan.validate()?;
    if inputs.len() != plan.token_count {
        return Err(DispatchError::TokenCountMismatch {
            expected: plan.token_count,
            actual: inputs.len(),
        });
    }
    if experts.len() != plan.expert_count {
        return Err(DispatchError::ExpertCountMismatch {
            expected: plan.expert_count,
            actual: experts.len(),
        });
    }
    let input_dim = experts.first().map(MlpExpert::input_dim).unwrap_or(0);
    let output_dim = experts.first().map(MlpExpert::output_dim).unwrap_or(0);
    if experts
        .iter()
        .any(|expert| expert.input_dim() != input_dim || expert.output_dim() != output_dim)
    {
        return Err(DispatchError::InvalidPlan(
            "experts must have common input and output dimensions",
        ));
    }
    for (token_index, input) in inputs.iter().enumerate() {
        if input.len() != input_dim {
            return Err(DispatchError::InputDimensionMismatch {
                token_index,
                expected: input_dim,
                actual: input.len(),
            });
        }
        if input.iter().any(|value| !value.is_finite()) {
            return Err(DispatchError::NonFiniteInput { token_index });
        }
    }
    for (expert_index, expert) in experts.iter().enumerate() {
        if expert.input_dim() != input_dim {
            return Err(DispatchError::ExpertInputDimensionMismatch {
                expert_index,
                expected: input_dim,
                actual: expert.input_dim(),
            });
        }
        if expert.output_dim() != output_dim {
            return Err(DispatchError::ExpertOutputDimensionMismatch {
                expert_index,
                expected: output_dim,
                actual: expert.output_dim(),
            });
        }
    }

    let route_count = plan.packed_routes.len();
    let packed_input_count = route_count
        .checked_mul(input_dim)
        .ok_or(DispatchError::TemporarySizeOverflow)?;
    let route_output_count = route_count
        .checked_mul(output_dim)
        .ok_or(DispatchError::TemporarySizeOverflow)?;
    let temporary_bytes = packed_input_count
        .checked_add(route_output_count)
        .and_then(|count| count.checked_mul(std::mem::size_of::<f32>()))
        .ok_or(DispatchError::TemporarySizeOverflow)?;

    let mut packed_inputs = Vec::with_capacity(packed_input_count);
    for route in &plan.packed_routes {
        packed_inputs.extend_from_slice(&inputs[route.token_index]);
    }
    let mut route_outputs = vec![0.0f32; route_output_count];
    for expert_index in 0..plan.expert_count {
        for route_index in plan.expert_offsets[expert_index]..plan.expert_offsets[expert_index + 1]
        {
            let input_start = route_index * input_dim;
            let output_start = route_index * output_dim;
            let route_output = experts[expert_index]
                .forward(&packed_inputs[input_start..input_start + input_dim])?;
            route_outputs[output_start..output_start + output_dim].copy_from_slice(&route_output);
        }
    }

    let mut outputs = vec![vec![0.0f32; output_dim]; plan.token_count];
    for (token_index, route_indices) in plan.inverse_routes.iter().enumerate() {
        for &route_index in route_indices {
            let route = &plan.packed_routes[route_index];
            let output_start = route_index * output_dim;
            for output_index in 0..output_dim {
                outputs[token_index][output_index] +=
                    route.weight * route_outputs[output_start + output_index];
            }
        }
        if outputs[token_index].iter().any(|value| !value.is_finite()) {
            return Err(DispatchError::NonFiniteExecutionValue);
        }
    }

    Ok(Execution {
        outputs,
        temporary_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(
        top_k: usize,
        capacity_factor: f32,
        overflow_policy: OverflowPolicy,
    ) -> RoutingConfig {
        RoutingConfig {
            top_k,
            capacity_factor,
            overflow_policy,
        }
    }

    #[test]
    fn stable_ties_and_surviving_gate_normalization() {
        let logits = vec![vec![2.0, 2.0, 1.0], vec![3.0, 0.0, 0.0]];
        let plan = route_and_pack(
            &logits,
            3,
            config(2, 0.75, OverflowPolicy::DropByTokenOrder),
        )
        .unwrap();

        assert_eq!(plan.capacity_per_expert, 1);
        assert_eq!(plan.rejected_routes.len(), 2);
        assert_eq!(plan.rejected_routes[0].token_index, 1);
        assert_eq!(plan.rejected_routes[0].expert_index, 0);
        assert_eq!(plan.packed_routes[0].expert_index, 0);
        for routes in &plan.inverse_routes {
            if !routes.is_empty() {
                let sum: f32 = routes
                    .iter()
                    .map(|index| plan.packed_routes[*index].weight)
                    .sum();
                assert!((sum - 1.0).abs() < 1e-6);
            }
        }
        plan.validate().unwrap();
    }

    #[test]
    fn global_priority_and_reroute_respect_capacity_without_duplicates() {
        let logits = vec![vec![10.0, 9.0, 8.0], vec![9.0, 8.0, 7.0]];
        let priority = route_and_pack(
            &logits,
            3,
            config(2, 0.5, OverflowPolicy::KeepHighestWeight),
        )
        .unwrap();
        assert_eq!(priority.capacity_per_expert, 1);
        assert_eq!(priority.rejected_routes.len(), 2);
        priority.validate().unwrap();

        let rerouted = route_and_pack(
            &logits,
            3,
            config(2, 0.5, OverflowPolicy::RerouteToNextBest),
        )
        .unwrap();
        assert_eq!(rerouted.rejected_routes.len(), 2);
        assert_eq!(rerouted.packed_routes.len(), 3);
        rerouted.validate().unwrap();
    }

    #[test]
    fn empty_routes_and_zero_capacity_have_defined_outputs() {
        let plan = route_and_pack(
            &[vec![1.0, 0.0], vec![0.0, 1.0]],
            2,
            config(1, 0.0, OverflowPolicy::DropByTokenOrder),
        )
        .unwrap();
        assert!(plan.packed_routes.is_empty());
        assert_eq!(plan.rejected_routes.len(), 2);
        let first = DenseLayer::new(1, 1, vec![2.0], vec![0.0]).unwrap();
        let second = DenseLayer::new(1, 1, vec![1.0], vec![0.0]).unwrap();
        let experts = vec![
            MlpExpert::new(first.clone(), second.clone()).unwrap(),
            MlpExpert::new(first, second).unwrap(),
        ];
        let result = execute_mlp(&plan, &[vec![1.0], vec![3.0]], &experts).unwrap();
        assert_eq!(result.outputs, vec![vec![0.0], vec![0.0]]);
        assert_eq!(result.temporary_bytes, 0);

        let empty =
            route_and_pack(&[], 2, config(2, 1.0, OverflowPolicy::DropByTokenOrder)).unwrap();
        assert_eq!(empty.capacity_per_expert, 0);
        assert_eq!(empty.expert_offsets, vec![0, 0, 0]);
    }

    #[test]
    fn mlp_execution_gathers_by_token_and_matches_hand_calculation() {
        let plan = route_and_pack(
            &[vec![0.0, 0.0], vec![0.0, 0.0]],
            2,
            config(2, 1.0, OverflowPolicy::DropByTokenOrder),
        )
        .unwrap();
        let first_layer =
            |scale| DenseLayer::new(2, 2, vec![scale, 0.0, 0.0, scale], vec![0.0, 0.0]).unwrap();
        let second_layer = |scale| DenseLayer::new(2, 1, vec![scale, scale], vec![0.0]).unwrap();
        let experts = vec![
            MlpExpert::new(first_layer(1.0), second_layer(1.0)).unwrap(),
            MlpExpert::new(first_layer(2.0), second_layer(1.0)).unwrap(),
        ];
        let result = execute_mlp(&plan, &[vec![2.0, 0.0], vec![0.0, 3.0]], &experts).unwrap();
        assert!((result.outputs[0][0] - 3.0).abs() < 1e-6);
        assert!((result.outputs[1][0] - 4.5).abs() < 1e-6);
        assert_eq!(result.temporary_bytes, 48);
    }
}
