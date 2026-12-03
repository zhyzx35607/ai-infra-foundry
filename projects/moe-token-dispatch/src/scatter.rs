use std::error::Error;
use std::fmt::{self, Display, Formatter};

use super::PackedBatch;

/// Errors returned while validating or applying a packed inverse scatter.
#[derive(Debug, Clone, PartialEq)]
pub enum ScatterError {
    InvalidOffsetsLength {
        expected: usize,
        actual: usize,
    },
    FirstOffsetNotZero {
        actual: usize,
    },
    NonMonotonicOffset {
        expert: usize,
        previous: usize,
        current: usize,
    },
    FinalOffsetMismatch {
        expected: usize,
        actual: usize,
    },
    RouteArrayLengthMismatch {
        token_indices: usize,
        route_weights: usize,
    },
    InvalidTokenIndex {
        route: usize,
        token_index: usize,
        token_count: usize,
    },
    NonFiniteWeight {
        route: usize,
        weight: f32,
    },
    ShapeOverflow,
    ExpertOutputShapeMismatch {
        expected: usize,
        actual: usize,
    },
    AllocationFailed {
        elements: usize,
    },
}

impl Display for ScatterError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOffsetsLength { expected, actual } => write!(
                formatter,
                "expert offsets have length {actual}, expected {expected}"
            ),
            Self::FirstOffsetNotZero { actual } => {
                write!(formatter, "first expert offset is {actual}, expected zero")
            }
            Self::NonMonotonicOffset {
                expert,
                previous,
                current,
            } => write!(
                formatter,
                "expert offset {expert} decreases from {previous} to {current}"
            ),
            Self::FinalOffsetMismatch { expected, actual } => write!(
                formatter,
                "final expert offset is {actual}, expected {expected} routes"
            ),
            Self::RouteArrayLengthMismatch {
                token_indices,
                route_weights,
            } => write!(
                formatter,
                "packed route arrays have different lengths ({token_indices} token indices, {route_weights} weights)"
            ),
            Self::InvalidTokenIndex {
                route,
                token_index,
                token_count,
            } => write!(
                formatter,
                "packed route {route} references token {token_index}, but there are {token_count} tokens"
            ),
            Self::NonFiniteWeight { route, weight } => {
                write!(formatter, "packed route {route} has non-finite weight {weight}")
            }
            Self::ShapeOverflow => write!(formatter, "scatter tensor shape overflows usize"),
            Self::ExpertOutputShapeMismatch { expected, actual } => write!(
                formatter,
                "expert output has {actual} values, expected {expected}"
            ),
            Self::AllocationFailed { elements } => write!(
                formatter,
                "could not allocate scatter output for {elements} values"
            ),
        }
    }
}

impl Error for ScatterError {}

/// Combines packed expert outputs back into token order using route weights.
///
/// Routes are traversed in packed expert-major order, so repeated calls over
/// the same packed batch use the same floating-point accumulation order.
/// Accumulation is performed in `f64`, and tokens with no accepted routes
/// retain their initialized zero output.
pub fn weighted_inverse_scatter(
    packed: &PackedBatch,
    expert_outputs: &[f32],
    width: usize,
) -> Result<Vec<f32>, ScatterError> {
    let route_count = packed.token_indices.len();
    if packed.route_weights.len() != route_count {
        return Err(ScatterError::RouteArrayLengthMismatch {
            token_indices: route_count,
            route_weights: packed.route_weights.len(),
        });
    }

    let expected_offsets = packed
        .expert_count
        .checked_add(1)
        .ok_or(ScatterError::ShapeOverflow)?;
    if packed.expert_offsets.len() != expected_offsets {
        return Err(ScatterError::InvalidOffsetsLength {
            expected: expected_offsets,
            actual: packed.expert_offsets.len(),
        });
    }
    if packed.expert_offsets[0] != 0 {
        return Err(ScatterError::FirstOffsetNotZero {
            actual: packed.expert_offsets[0],
        });
    }
    for expert in 0..packed.expert_count {
        let previous = packed.expert_offsets[expert];
        let current = packed.expert_offsets[expert + 1];
        if current < previous {
            return Err(ScatterError::NonMonotonicOffset {
                expert: expert + 1,
                previous,
                current,
            });
        }
    }
    let final_offset = packed.expert_offsets[packed.expert_count];
    if final_offset != route_count {
        return Err(ScatterError::FinalOffsetMismatch {
            expected: route_count,
            actual: final_offset,
        });
    }

    for (route, &token_index) in packed.token_indices.iter().enumerate() {
        if token_index >= packed.token_count {
            return Err(ScatterError::InvalidTokenIndex {
                route,
                token_index,
                token_count: packed.token_count,
            });
        }
        let weight = packed.route_weights[route];
        if !weight.is_finite() {
            return Err(ScatterError::NonFiniteWeight { route, weight });
        }
    }

    let expert_output_count = route_count
        .checked_mul(width)
        .ok_or(ScatterError::ShapeOverflow)?;
    if expert_outputs.len() != expert_output_count {
        return Err(ScatterError::ExpertOutputShapeMismatch {
            expected: expert_output_count,
            actual: expert_outputs.len(),
        });
    }
    let output_count = packed
        .token_count
        .checked_mul(width)
        .ok_or(ScatterError::ShapeOverflow)?;

    let mut accumulated = Vec::new();
    accumulated
        .try_reserve_exact(output_count)
        .map_err(|_| ScatterError::AllocationFailed {
            elements: output_count,
        })?;
    accumulated.resize(output_count, 0.0_f64);

    for route in 0..route_count {
        let token_start = packed.token_indices[route] * width;
        let expert_start = route * width;
        let weight = f64::from(packed.route_weights[route]);
        for column in 0..width {
            accumulated[token_start + column] +=
                f64::from(expert_outputs[expert_start + column]) * weight;
        }
    }

    let mut output = Vec::new();
    output
        .try_reserve_exact(output_count)
        .map_err(|_| ScatterError::AllocationFailed {
            elements: output_count,
        })?;
    output.extend(accumulated.into_iter().map(|value| value as f32));
    Ok(output)
}
