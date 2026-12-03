//! Deterministic fairness and latency summary helpers for scheduler reports.

use std::collections::BTreeMap;
use std::fmt;

/// Error returned when service cannot be normalized against tenant weights.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FairnessError {
    /// A tenant with recorded work has no configured weight.
    MissingWeight(String),
    /// Tenant weights must be positive to define a normalized share.
    ZeroWeight(String),
}

impl fmt::Display for FairnessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingWeight(tenant) => {
                write!(
                    formatter,
                    "tenant {tenant:?} has service but no configured weight"
                )
            }
            Self::ZeroWeight(tenant) => {
                write!(formatter, "tenant {tenant:?} has a zero weight")
            }
        }
    }
}

impl std::error::Error for FairnessError {}

/// Computes Jain's fairness index over service normalized by tenant weight.
///
/// Each tenant's allocation is `served_work / weight`; the returned index is
/// Jain's index over those normalized allocations, so equal weighted shares
/// score 1.0. Every configured tenant participates, including tenants with no
/// service. An empty tenant set and a set where all tenants received zero work
/// both return 1.0. A service entry without a configured weight, or any zero
/// configured weight, returns an error.
pub fn weighted_jain_index(
    served_work: &BTreeMap<String, u64>,
    tenant_weights: &BTreeMap<String, u32>,
) -> Result<f64, FairnessError> {
    for tenant in served_work.keys() {
        if !tenant_weights.contains_key(tenant) {
            return Err(FairnessError::MissingWeight(tenant.clone()));
        }
    }

    let mut normalized = Vec::with_capacity(tenant_weights.len());
    for (tenant, weight) in tenant_weights {
        if *weight == 0 {
            return Err(FairnessError::ZeroWeight(tenant.clone()));
        }
        normalized.push(served_work.get(tenant).copied().unwrap_or(0) as f64 / f64::from(*weight));
    }

    if normalized.is_empty() || normalized.iter().all(|value| *value == 0.0) {
        return Ok(1.0);
    }

    // Scaling by the largest allocation avoids overflowing when squaring large
    // u64 service totals while preserving Jain's ratio.
    let largest = normalized.iter().copied().fold(0.0_f64, f64::max);
    let scaled: Vec<f64> = normalized.iter().map(|value| value / largest).collect();
    let sum = scaled.iter().sum::<f64>();
    let sum_squares = scaled.iter().map(|value| value * value).sum::<f64>();
    let index = (sum * sum) / (scaled.len() as f64 * sum_squares);

    // Floating point rounding can put a theoretically bounded value a few ulps
    // outside the interval.
    Ok(index.clamp(0.0, 1.0))
}

/// Computes one-based nearest-rank percentile for an unsorted latency sample.
///
/// `percentile` must be in `1..=100`; empty samples and invalid percentiles
/// return `None`. The input slice is left unchanged.
pub fn nearest_rank_percentile(samples: &[u64], percentile: u8) -> Option<u64> {
    if samples.is_empty() || !(1..=100).contains(&percentile) {
        return None;
    }

    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let numerator = u128::from(percentile) * sorted.len() as u128;
    let rank = numerator.div_ceil(100) as usize;
    sorted.get(rank.saturating_sub(1)).copied()
}

/// Common latency percentiles for one tenant, measured in the caller's time unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LatencyPercentiles {
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
}

/// Computes p50, p95, and p99 using deterministic nearest-rank semantics.
/// Returns `None` when the tenant has no latency samples.
pub fn latency_percentiles(samples: &[u64]) -> Option<LatencyPercentiles> {
    if samples.is_empty() {
        return None;
    }

    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let nearest = |percentile: u8| {
        let rank = (u128::from(percentile) * sorted.len() as u128).div_ceil(100) as usize;
        sorted[rank - 1]
    };

    Some(LatencyPercentiles {
        p50: nearest(50),
        p95: nearest(95),
        p99: nearest(99),
    })
}

#[cfg(test)]
mod tests {
    use super::{latency_percentiles, nearest_rank_percentile, weighted_jain_index, FairnessError};
    use std::collections::BTreeMap;

    #[test]
    fn weighted_shares_are_compared_after_normalization() {
        let served = BTreeMap::from([("small".to_owned(), 10), ("large".to_owned(), 20)]);
        let weights = BTreeMap::from([("small".to_owned(), 1), ("large".to_owned(), 2)]);

        assert_eq!(weighted_jain_index(&served, &weights), Ok(1.0));
    }

    #[test]
    fn zero_service_tenants_participate_and_empty_work_is_neutral() {
        let served = BTreeMap::from([("busy".to_owned(), 10)]);
        let weights = BTreeMap::from([("busy".to_owned(), 1), ("idle".to_owned(), 1)]);
        assert_eq!(weighted_jain_index(&served, &weights), Ok(0.5));

        let no_service = BTreeMap::new();
        assert_eq!(weighted_jain_index(&no_service, &weights), Ok(1.0));
        assert_eq!(weighted_jain_index(&no_service, &BTreeMap::new()), Ok(1.0));
    }

    #[test]
    fn nearest_rank_percentiles_sort_without_mutating_input() {
        let samples = [50, 10, 40, 20, 30];
        assert_eq!(nearest_rank_percentile(&samples, 50), Some(30));
        assert_eq!(nearest_rank_percentile(&samples, 95), Some(50));
        assert_eq!(nearest_rank_percentile(&samples, 0), None);
        assert_eq!(latency_percentiles(&samples).unwrap().p99, 50);
        assert_eq!(samples, [50, 10, 40, 20, 30]);
        assert_eq!(latency_percentiles(&[]), None);
    }

    #[test]
    fn invalid_weight_configuration_is_reported() {
        let service = BTreeMap::from([("unknown".to_owned(), 1)]);
        assert_eq!(
            weighted_jain_index(&service, &BTreeMap::new()),
            Err(FairnessError::MissingWeight("unknown".to_owned()))
        );

        let invalid = BTreeMap::from([("tenant".to_owned(), 0)]);
        assert_eq!(
            weighted_jain_index(&BTreeMap::new(), &invalid),
            Err(FairnessError::ZeroWeight("tenant".to_owned()))
        );
    }
}
