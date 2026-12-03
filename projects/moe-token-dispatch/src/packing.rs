use std::error::Error;
use std::fmt;
use std::mem::size_of;

use super::{Route, RoutedBatch};

/// Expert-major route data produced by [`pack_routes`].
///
/// Routes for expert `e` occupy `expert_offsets[e]..expert_offsets[e + 1]`.
/// `allocation_bytes` records the logical peak bytes requested by packing,
/// including its temporary cursor array.
#[derive(Clone, Debug, PartialEq)]
pub struct PackedBatch {
    pub token_indices: Vec<usize>,
    pub route_weights: Vec<f32>,
    pub expert_offsets: Vec<usize>,
    pub expert_count: usize,
    pub token_count: usize,
    pub allocation_bytes: usize,
}

/// Failure while validating or allocating a packed route batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackingError {
    InvalidMetadata(String),
    SizeOverflow,
    AllocationLimit { requested: usize, limit: usize },
    AllocationFailed,
}

impl fmt::Display for PackingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMetadata(message) => write!(f, "invalid routed batch: {message}"),
            Self::SizeOverflow => write!(f, "packed route allocation size overflowed usize"),
            Self::AllocationLimit { requested, limit } => write!(
                f,
                "packing needs {requested} logical bytes, exceeding the {limit}-byte limit"
            ),
            Self::AllocationFailed => write!(f, "unable to reserve packed route memory"),
        }
    }
}

impl Error for PackingError {}

/// Stable counting-sort packing of token-major assignments into expert batches.
///
/// The byte limit applies before allocation and includes the final token index,
/// route weight, and offset arrays as well as the temporary expert cursor.
pub fn pack_routes(
    routed: &RoutedBatch,
    max_allocation_bytes: usize,
) -> Result<PackedBatch, PackingError> {
    validate_routes(routed)?;

    let route_count = routed.assignments.len();
    let offset_count = routed
        .expert_count
        .checked_add(1)
        .ok_or(PackingError::SizeOverflow)?;
    let output_bytes = route_count
        .checked_mul(size_of::<usize>() + size_of::<f32>())
        .and_then(|route_bytes| {
            offset_count
                .checked_mul(size_of::<usize>())
                .and_then(|offset_bytes| route_bytes.checked_add(offset_bytes))
        })
        .ok_or(PackingError::SizeOverflow)?;
    let cursor_bytes = routed
        .expert_count
        .checked_mul(size_of::<usize>())
        .ok_or(PackingError::SizeOverflow)?;
    let allocation_bytes = output_bytes
        .checked_add(cursor_bytes)
        .ok_or(PackingError::SizeOverflow)?;
    if allocation_bytes > max_allocation_bytes {
        return Err(PackingError::AllocationLimit {
            requested: allocation_bytes,
            limit: max_allocation_bytes,
        });
    }

    let mut expert_offsets = Vec::new();
    expert_offsets
        .try_reserve_exact(offset_count)
        .map_err(|_| PackingError::AllocationFailed)?;
    expert_offsets.push(0);
    for &count in &routed.counts_by_expert {
        let next = expert_offsets
            .last()
            .copied()
            .unwrap_or(0usize)
            .checked_add(count)
            .ok_or(PackingError::SizeOverflow)?;
        expert_offsets.push(next);
    }
    if expert_offsets.last().copied().unwrap_or(0) != route_count {
        return Err(PackingError::InvalidMetadata(
            "per-expert counts do not sum to the route count".to_owned(),
        ));
    }

    let mut cursor = Vec::new();
    cursor
        .try_reserve_exact(routed.expert_count)
        .map_err(|_| PackingError::AllocationFailed)?;
    cursor.resize(routed.expert_count, 0usize);
    for route in &routed.assignments {
        cursor[route.expert_index] = cursor[route.expert_index]
            .checked_add(1)
            .ok_or(PackingError::SizeOverflow)?;
    }
    if cursor != routed.counts_by_expert {
        return Err(PackingError::InvalidMetadata(
            "per-expert counts do not match route assignments".to_owned(),
        ));
    }

    let mut token_indices = Vec::new();
    token_indices
        .try_reserve_exact(route_count)
        .map_err(|_| PackingError::AllocationFailed)?;
    token_indices.resize(route_count, 0);

    let mut route_weights = Vec::new();
    route_weights
        .try_reserve_exact(route_count)
        .map_err(|_| PackingError::AllocationFailed)?;
    route_weights.resize(route_count, 0.0);

    cursor.copy_from_slice(&expert_offsets[..routed.expert_count]);

    for route in &routed.assignments {
        let destination = cursor[route.expert_index];
        token_indices[destination] = route.token_index;
        route_weights[destination] = route.weight;
        cursor[route.expert_index] += 1;
    }

    Ok(PackedBatch {
        token_indices,
        route_weights,
        expert_offsets,
        expert_count: routed.expert_count,
        token_count: routed.token_count,
        allocation_bytes,
    })
}

fn validate_routes(routed: &RoutedBatch) -> Result<(), PackingError> {
    if routed.counts_by_expert.len() != routed.expert_count {
        return Err(PackingError::InvalidMetadata(format!(
            "expected {} per-expert counts, got {}",
            routed.expert_count,
            routed.counts_by_expert.len()
        )));
    }

    for (index, route) in routed.assignments.iter().enumerate() {
        validate_route(routed, route, index)?;
    }

    Ok(())
}

fn validate_route(routed: &RoutedBatch, route: &Route, index: usize) -> Result<(), PackingError> {
    if route.token_index >= routed.token_count {
        return Err(PackingError::InvalidMetadata(format!(
            "route {index} references token {}, outside token count {}",
            route.token_index, routed.token_count
        )));
    }
    if route.expert_index >= routed.expert_count {
        return Err(PackingError::InvalidMetadata(format!(
            "route {index} references expert {}, outside expert count {}",
            route.expert_index, routed.expert_count
        )));
    }
    if !route.weight.is_finite() {
        return Err(PackingError::InvalidMetadata(format!(
            "route {index} has non-finite weight {}",
            route.weight
        )));
    }
    Ok(())
}
