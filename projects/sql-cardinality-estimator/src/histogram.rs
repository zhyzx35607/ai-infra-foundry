//! Construction and deterministic merging of compact numeric histograms.
//!
//! A bucket stores optional lower and inclusive upper bounds plus the
//! cumulative fraction of non-null values. Older compact statistics may omit
//! the lower bound. Merging approximates each source bucket's mass at its
//! upper endpoint while carrying the lowest known input bound conservatively.

use serde::{Deserialize, Serialize};

/// A cumulative histogram bucket compatible with the estimator statistics
/// schema.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Bucket {
    /// Inclusive lower bound for this bucket, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower: Option<f64>,
    /// Inclusive numeric upper bound for this bucket.
    pub upper: f64,
    /// Fraction of input observations at or below `upper`.
    pub cumulative_fraction: f64,
}

/// Build a deterministic equi-depth histogram with at most `max_bins`
/// buckets. Values must be finite. Equal values are never split between bins,
/// so duplicate-heavy input can produce fewer buckets than requested.
///
/// Empty input returns an empty histogram; a zero bin limit is an error.
pub fn build_histogram(values: &[f64], max_bins: usize) -> Result<Vec<Bucket>, String> {
    if max_bins == 0 {
        return Err("max_bins must be positive".into());
    }
    if values.iter().any(|value| !value.is_finite()) {
        return Err("histogram values must be finite".into());
    }
    if values.is_empty() {
        return Ok(Vec::new());
    }

    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let bin_count = max_bins.min(sorted.len());
    let mut buckets = Vec::with_capacity(bin_count);
    let mut start = 0;

    for bin in 1..=bin_count {
        let target = quantile_boundary(sorted.len(), bin, bin_count);
        let mut end = target.max(start + 1);
        while end < sorted.len() && sorted[end] == sorted[end - 1] {
            end += 1;
        }
        buckets.push(Bucket {
            lower: Some(sorted[start]),
            upper: sorted[end - 1],
            cumulative_fraction: end as f64 / sorted.len() as f64,
        });
        start = end;
        if start == sorted.len() {
            break;
        }
    }

    Ok(buckets)
}

/// Merge weighted histograms into at most `max_bins` buckets.
///
/// Each input is paired with its represented row mass. Empty histograms and
/// zero-weight inputs are ignored. Non-empty cumulative fractions are
/// normalized to their final fraction, which permits compact inputs whose
/// final cumulative value is slightly below one. Buckets with the same upper
/// endpoint are combined before quantile coarsening. All intermediate values
/// are sorted before summation so the result does not depend on input order.
///
/// Merging cannot recover the values hidden inside a source bucket; its row
/// mass is placed at that bucket's upper endpoint. Invalid weights or
/// malformed histograms return an error.
pub fn merge_histograms(
    inputs: &[(&[Bucket], f64)],
    max_bins: usize,
) -> Result<Vec<Bucket>, String> {
    if max_bins == 0 {
        return Err("max_bins must be positive".into());
    }

    let mut atoms = Vec::new();
    for (histogram, weight) in inputs {
        if !weight.is_finite() || *weight < 0.0 {
            return Err("histogram weights must be finite and non-negative".into());
        }
        if *weight == 0.0 || histogram.is_empty() {
            continue;
        }
        validate_histogram(histogram)?;
        let final_fraction = histogram
            .last()
            .expect("non-empty histogram")
            .cumulative_fraction;
        if final_fraction == 0.0 {
            return Err("non-empty histograms must have positive cumulative mass".into());
        }

        let mut previous = 0.0;
        for (index, bucket) in histogram.iter().enumerate() {
            let normalized = if index + 1 == histogram.len() {
                1.0
            } else {
                (bucket.cumulative_fraction / final_fraction).clamp(0.0, 1.0)
            };
            let fraction = (normalized - previous).max(0.0);
            let mass = *weight * fraction;
            if !mass.is_finite() {
                return Err("weighted histogram mass exceeds finite range".into());
            }
            if mass > 0.0 {
                atoms.push((bucket.upper, bucket.lower.unwrap_or(bucket.upper), mass));
            }
            previous = normalized;
        }
    }
    if atoms.is_empty() {
        return Ok(Vec::new());
    }

    atoms.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
            .then_with(|| left.2.total_cmp(&right.2))
    });
    let mut points: Vec<(f64, f64, f64)> = Vec::with_capacity(atoms.len());
    for (upper, lower, mass) in atoms {
        if let Some((last_upper, last_lower, last_mass)) = points.last_mut() {
            if *last_upper == upper {
                *last_mass += mass;
                if !last_mass.is_finite() {
                    return Err("merged histogram mass exceeds finite range".into());
                }
                // Treat -0.0 and +0.0 as the same numeric endpoint and keep a
                // canonical, order-independent representation.
                *last_upper = if upper == 0.0 { 0.0 } else { upper };
                *last_lower = last_lower.min(lower);
                continue;
            }
        }
        points.push((
            if upper == 0.0 { 0.0 } else { upper },
            if lower == 0.0 { 0.0 } else { lower },
            mass,
        ));
    }

    let total_mass = points.iter().try_fold(0.0, |sum, (_, _, mass)| {
        let next = sum + mass;
        if next.is_finite() {
            Ok(next)
        } else {
            Err("merged histogram mass exceeds finite range".to_string())
        }
    })?;
    if total_mass <= 0.0 {
        return Ok(Vec::new());
    }

    let bin_count = max_bins.min(points.len());
    let mut output: Vec<Bucket> = Vec::with_capacity(bin_count);
    let mut consumed = 0.0;
    let mut current_bin = 0;
    let mut current_mass = 0.0;

    for (upper, lower, mass) in points {
        let center = consumed + mass / 2.0;
        while current_bin + 1 < bin_count
            && center >= quantile_boundary_f64(total_mass, current_bin + 1, bin_count)
        {
            current_bin += 1;
        }

        if output.is_empty() || current_bin > output.len() - 1 {
            if !output.is_empty() {
                let previous_fraction = output
                    .iter()
                    .rev()
                    .nth(1)
                    .map(|bucket| bucket.cumulative_fraction)
                    .unwrap_or(0.0);
                output
                    .last_mut()
                    .expect("non-empty output")
                    .cumulative_fraction =
                    (previous_fraction + current_mass / total_mass).clamp(previous_fraction, 1.0);
            }
            output.push(Bucket {
                lower: Some(lower),
                upper,
                cumulative_fraction: 0.0,
            });
            current_mass = mass;
        } else {
            let last = output.last_mut().expect("non-empty output");
            last.lower = Some(last.lower.unwrap_or(last.upper).min(lower));
            last.upper = upper;
            current_mass += mass;
        }
        consumed += mass;
    }
    if !output.is_empty() {
        let previous_fraction = output
            .iter()
            .rev()
            .nth(1)
            .map(|bucket| bucket.cumulative_fraction)
            .unwrap_or(0.0);
        output
            .last_mut()
            .expect("non-empty output")
            .cumulative_fraction =
            (previous_fraction + current_mass / total_mass).clamp(previous_fraction, 1.0);
    }
    if let Some(last) = output.last_mut() {
        // Avoid a final fraction slightly below one due to floating point
        // summation and make downstream validation straightforward.
        last.cumulative_fraction = 1.0;
    }
    Ok(output)
}

fn validate_histogram(histogram: &[Bucket]) -> Result<(), String> {
    let mut previous_upper: Option<f64> = None;
    let mut previous_fraction = 0.0;
    for bucket in histogram {
        if !bucket.upper.is_finite()
            || bucket
                .lower
                .is_some_and(|lower| !lower.is_finite() || lower > bucket.upper)
            || !bucket.cumulative_fraction.is_finite()
            || !(0.0..=1.0).contains(&bucket.cumulative_fraction)
        {
            return Err("histogram bounds and fractions must be finite and in range".into());
        }
        if let Some(previous) = previous_upper {
            if bucket.upper.total_cmp(&previous).is_lt() || bucket.upper == previous {
                return Err("histogram upper bounds must be strictly increasing".into());
            }
        }
        if bucket.cumulative_fraction < previous_fraction {
            return Err("histogram cumulative fractions must be non-decreasing".into());
        }
        previous_upper = Some(bucket.upper);
        previous_fraction = bucket.cumulative_fraction;
    }
    Ok(())
}

fn quantile_boundary(length: usize, bin: usize, bins: usize) -> usize {
    // ceil(length * bin / bins), with wide arithmetic to avoid overflow.
    let numerator = (length as u128) * (bin as u128);
    let denominator = bins as u128;
    usize::try_from(numerator.div_ceil(denominator)).expect("boundary is at most input length")
}

fn quantile_boundary_f64(total: f64, bin: usize, bins: usize) -> f64 {
    (total / bins as f64) * bin as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn construction_is_deterministic_bounded_and_keeps_ties_together() {
        let uniform: Vec<f64> = (0..100).map(f64::from).collect();
        let histogram = build_histogram(&uniform, 10).unwrap();
        assert_eq!(histogram, build_histogram(&uniform, 10).unwrap());
        assert_eq!(histogram.len(), 10);
        assert_eq!(histogram.last().unwrap().cumulative_fraction, 1.0);

        let skewed = vec![4.0; 90]
            .into_iter()
            .chain((0..10).map(f64::from))
            .collect::<Vec<_>>();
        let histogram = build_histogram(&skewed, 5).unwrap();
        assert!(histogram.len() <= 5);
        assert_eq!(histogram[0].lower, Some(0.0));
        assert_eq!(histogram[0].upper, 4.0);
        assert_eq!(histogram.last().unwrap().cumulative_fraction, 1.0);
    }

    #[test]
    fn weighted_merge_is_bounded_and_order_independent() {
        let low = build_histogram(&[1.0, 1.0, 2.0, 3.0], 3).unwrap();
        let high = build_histogram(&[2.0, 4.0, 5.0, 5.0], 3).unwrap();
        let merged = merge_histograms(&[(&low, 4.0), (&high, 8.0)], 3).unwrap();
        let reversed = merge_histograms(&[(&high, 8.0), (&low, 4.0)], 3).unwrap();
        assert_eq!(merged, reversed);
        assert!(merged.len() <= 3);
        assert_eq!(merged.last().unwrap().cumulative_fraction, 1.0);
        assert!(merged.windows(2).all(|pair| pair[0].upper < pair[1].upper
            && pair[0].cumulative_fraction < pair[1].cumulative_fraction));
    }

    #[test]
    fn empty_inputs_are_ignored_and_invalid_data_is_rejected() {
        assert!(build_histogram(&[], 0).is_err());
        assert!(build_histogram(&[f64::INFINITY], 2).is_err());
        assert!(build_histogram(&[], 4).unwrap().is_empty());
        let empty = Vec::new();
        assert!(merge_histograms(&[(&empty, 1.0)], 2).unwrap().is_empty());
        assert!(merge_histograms(&[(&empty, -1.0)], 2).is_err());
        assert!(merge_histograms(&[(&empty, 1.0)], 0).is_err());
        let malformed = [Bucket {
            lower: None,
            upper: 1.0,
            cumulative_fraction: 1.1,
        }];
        assert!(merge_histograms(&[(&malformed, 1.0)], 2).is_err());
    }
}
