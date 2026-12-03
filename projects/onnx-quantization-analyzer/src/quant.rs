//! Analytical error estimates for affine integer quantizers.
//!
//! These estimates use only calibration metadata. Histogram bins are modeled
//! as uniform density over each bin; range-only calibration is modeled as a
//! uniform distribution over the supplied interval.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_HISTOGRAM_BINS: usize = 1_000_000;

/// Calibration supplied for one tensor. Histogram edges must have one more
/// entry than counts, with one count for each interval `[edges[i], edges[i+1])`.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum CalibrationStats {
    Range { min: f64, max: f64 },
    Histogram { edges: Vec<f64>, counts: Vec<f64> },
}

impl<'de> Deserialize<'de> for CalibrationStats {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(default)]
            min: Option<f64>,
            #[serde(default)]
            max: Option<f64>,
            #[serde(default)]
            edges: Option<Vec<f64>>,
            #[serde(default)]
            counts: Option<Vec<f64>>,
        }

        let fields = Fields::deserialize(deserializer)?;
        match (fields.min, fields.max, fields.edges, fields.counts) {
            (Some(min), Some(max), None, None) => Ok(Self::Range { min, max }),
            (None, None, Some(edges), Some(counts)) => Ok(Self::Histogram { edges, counts }),
            _ => Err(serde::de::Error::custom(
                "calibration entry must contain exactly min/max or edges/counts",
            )),
        }
    }
}

/// Direct map keyed by ONNX tensor name, suitable for deserializing a fixture's
/// `calibration` object.
pub type Calibration = BTreeMap<String, CalibrationStats>;

/// Quantizer settings. Optional bounds override the quantization range while
/// calibration values continue to determine the measured distribution.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct QuantizationConfig {
    pub name: String,
    pub bits: u8,
    pub symmetric: bool,
    #[serde(default)]
    pub narrow_range: bool,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

/// Per-tensor estimate for a candidate quantizer.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct TensorEstimate {
    pub step: f64,
    pub zero_point: i32,
    pub integer_min: i32,
    pub integer_max: i32,
    pub representable_min: f64,
    pub representable_max: f64,
    pub clipping_fraction: f64,
    /// Expected in-range quantization-noise contribution, `step² / 12` per
    /// in-range value under the uniform quantization-noise assumption.
    pub quantization_mse: f64,
    /// Expected squared error from values outside the representable interval.
    pub clipping_mse: f64,
    pub total_mse: f64,
    pub uncertainty: Vec<String>,
}

/// Validate calibration data and return its observed support.
pub fn calibration_bounds(stats: &CalibrationStats) -> Result<(f64, f64), String> {
    match stats {
        CalibrationStats::Range { min, max } => {
            if !min.is_finite() || !max.is_finite() || min > max {
                return Err("calibration range must have finite min <= max".into());
            }
            if !(*max - *min).is_finite() {
                return Err("calibration range span overflows floating-point range".into());
            }
            Ok((*min, *max))
        }
        CalibrationStats::Histogram { edges, counts } => {
            validate_histogram(edges, counts)?;
            Ok((edges[0], edges[edges.len() - 1]))
        }
    }
}

/// Validate a candidate before using it for any tensor.
pub fn validate_config(config: &QuantizationConfig) -> Result<(), String> {
    if config.name.trim().is_empty() {
        return Err("candidate name must not be empty".into());
    }
    if !(2..=16).contains(&config.bits) {
        return Err(format!(
            "candidate {} bit width must be in 2..=16",
            config.name
        ));
    }
    match (config.min, config.max) {
        (Some(min), Some(max)) if min.is_finite() && max.is_finite() && min < max => {
            if !(max - min).is_finite() {
                return Err(format!("candidate {} range span overflows", config.name));
            }
        }
        (None, None) => {}
        _ => {
            return Err(format!(
                "candidate {} range must provide finite min < max",
                config.name
            ))
        }
    }
    Ok(())
}

/// Estimate quantization error for a tensor from ranges or a calibration
/// histogram. No model execution or tensor values are required.
pub fn estimate_tensor(
    stats: &CalibrationStats,
    config: &QuantizationConfig,
) -> Result<TensorEstimate, String> {
    validate_config(config)?;
    let (observed_min, observed_max) = calibration_bounds(stats)?;
    let (range_min, range_max) = match (config.min, config.max) {
        (Some(min), Some(max)) => (min, max),
        (None, None) if config.symmetric => {
            let radius = observed_min.abs().max(observed_max.abs());
            (-radius, radius)
        }
        (None, None) => (observed_min, observed_max),
        _ => unreachable!("validated candidate range is either fully set or absent"),
    };

    let (integer_min, integer_max) = integer_range(config);
    let code_count = (integer_max - integer_min) as f64;
    let mut uncertainty = match stats {
        CalibrationStats::Range { min, max } if min == max => vec![
            "degenerate range gives no distribution width; a finite scale convention is used"
                .into(),
        ],
        CalibrationStats::Range { .. } => {
            vec!["range-only calibration is modeled as uniform over the observed interval".into()]
        }
        CalibrationStats::Histogram { .. } => {
            vec!["histogram bins are modeled as uniform within each bin".into()]
        }
    };
    if (range_min, range_max) != (observed_min, observed_max) {
        uncertainty
            .push("candidate quantization bounds differ from observed calibration support".into());
    }
    uncertainty
        .push("estimate excludes tensor correlations and downstream operator Jacobians".into());

    let (step, zero_point) = if config.symmetric {
        // Symmetric signed quantization fixes zero's integer code to zero. The
        // extra negative code in a full-range signed encoding is retained when
        // narrow_range is false, so its real interval can extend one step below
        // the positive endpoint.
        let divisor = integer_max as f64;
        let radius = range_min.abs().max(range_max.abs());
        let step = if radius == 0.0 { 1.0 } else { radius / divisor };
        (checked_step(step, &config.name)?, 0)
    } else {
        let span = range_max - range_min;
        if span == 0.0 {
            // A point range cannot determine a scale. Pick a finite scale that
            // spans the constant's magnitude in the available codes.
            let magnitude = range_min.abs();
            let scale = if magnitude == 0.0 {
                1.0
            } else {
                magnitude / code_count
            };
            let scale = checked_step(if scale == 0.0 { magnitude } else { scale }, &config.name)?;
            let zero_point = if range_min > 0.0 {
                integer_min
            } else if range_min < 0.0 {
                integer_max
            } else {
                integer_min.max(0).min(integer_max)
            };
            (scale, zero_point)
        } else {
            let scale = checked_step(span / code_count, &config.name)?;
            let zero_point = asymmetric_zero_point(range_min, scale, integer_min, integer_max);
            (scale, zero_point)
        }
    };

    let representable_min = (integer_min - zero_point) as f64 * step;
    let representable_max = (integer_max - zero_point) as f64 * step;
    if !representable_min.is_finite() || !representable_max.is_finite() {
        return Err(format!(
            "candidate {} produces non-finite quantization bounds",
            config.name
        ));
    }

    let distribution = distribution_metrics(
        stats,
        representable_min,
        representable_max,
        step,
        zero_point,
    )?;
    let total_mse = distribution.quantization_mse + distribution.clipping_mse;
    if !total_mse.is_finite() {
        return Err("estimated quantization error overflows floating-point range".into());
    }

    Ok(TensorEstimate {
        step,
        zero_point,
        integer_min,
        integer_max,
        representable_min,
        representable_max,
        clipping_fraction: distribution.clipping_fraction,
        quantization_mse: distribution.quantization_mse,
        clipping_mse: distribution.clipping_mse,
        total_mse,
        uncertainty,
    })
}

#[derive(Clone, Copy)]
struct DistributionMetrics {
    clipping_fraction: f64,
    quantization_mse: f64,
    clipping_mse: f64,
}

fn integer_range(config: &QuantizationConfig) -> (i32, i32) {
    if config.symmetric {
        let positive_max = (1_i32 << (config.bits - 1)) - 1;
        let negative_min = if config.narrow_range {
            -positive_max
        } else {
            -(1_i32 << (config.bits - 1))
        };
        (negative_min, positive_max)
    } else {
        let low = i32::from(config.narrow_range);
        (low, (1_i32 << config.bits) - 1)
    }
}

fn checked_step(step: f64, candidate: &str) -> Result<f64, String> {
    if step.is_finite() && step > 0.0 {
        Ok(step)
    } else {
        Err(format!(
            "candidate {candidate} produces an invalid quantization step"
        ))
    }
}

fn asymmetric_zero_point(min: f64, step: f64, integer_min: i32, integer_max: i32) -> i32 {
    let offset = min / step;
    if !offset.is_finite() {
        return if min.is_sign_negative() {
            integer_max
        } else {
            integer_min
        };
    }
    let ideal = integer_min as f64 - offset;
    if ideal <= integer_min as f64 {
        integer_min
    } else if ideal >= integer_max as f64 {
        integer_max
    } else {
        ideal.round() as i32
    }
}

fn distribution_metrics(
    stats: &CalibrationStats,
    lower: f64,
    upper: f64,
    step: f64,
    zero_point: i32,
) -> Result<DistributionMetrics, String> {
    match stats {
        CalibrationStats::Range { min, max } if min == max => {
            let qmin = (lower / step).round();
            let qmax = (upper / step).round();
            let code = (min / step + f64::from(zero_point))
                .round()
                .clamp(qmin + f64::from(zero_point), qmax + f64::from(zero_point));
            let quantized = (code - f64::from(zero_point)) * step;
            let error = *min - quantized;
            let mse = checked_square(error)?;
            Ok(DistributionMetrics {
                clipping_fraction: 0.0,
                quantization_mse: mse,
                clipping_mse: 0.0,
            })
        }
        CalibrationStats::Range { min, max } => interval_metrics(*min, *max, lower, upper, step),
        CalibrationStats::Histogram { edges, counts } => {
            validate_histogram(edges, counts)?;
            let largest_count = counts.iter().copied().fold(0.0_f64, f64::max);
            let normalized_total: f64 = counts.iter().map(|count| count / largest_count).sum();
            if !normalized_total.is_finite() || normalized_total <= 0.0 {
                return Err("histogram must have positive finite total count".into());
            }
            let mut clipping_fraction = 0.0;
            let mut quantization_mse = 0.0;
            let mut clipping_mse = 0.0;
            for (index, count) in counts.iter().enumerate() {
                if *count == 0.0 {
                    continue;
                }
                let bin_probability = (count / largest_count) / normalized_total;
                let bin = interval_metrics(edges[index], edges[index + 1], lower, upper, step)?;
                clipping_fraction += bin_probability * bin.clipping_fraction;
                quantization_mse += bin_probability * bin.quantization_mse;
                clipping_mse += bin_probability * bin.clipping_mse;
            }
            if !clipping_fraction.is_finite()
                || !quantization_mse.is_finite()
                || !clipping_mse.is_finite()
            {
                return Err("histogram error estimate overflows floating-point range".into());
            }
            Ok(DistributionMetrics {
                clipping_fraction,
                quantization_mse,
                clipping_mse,
            })
        }
    }
}

fn interval_metrics(
    min: f64,
    max: f64,
    lower: f64,
    upper: f64,
    step: f64,
) -> Result<DistributionMetrics, String> {
    let width = max - min;
    if !width.is_finite() || width <= 0.0 {
        return Err("calibration interval must have a finite positive width".into());
    }
    let below_end = max.min(lower);
    let below_width = (below_end - min).max(0.0);
    let above_start = min.max(upper);
    let above_width = (max - above_start).max(0.0);
    let clipping_fraction = ((below_width + above_width) / width).clamp(0.0, 1.0);

    let below_mse = if below_width == 0.0 {
        0.0
    } else {
        uniform_squared_distance(min, below_end, lower, true)? / width
    };
    let above_mse = if above_width == 0.0 {
        0.0
    } else {
        uniform_squared_distance(above_start, max, upper, false)? / width
    };
    let clipping_mse = below_mse + above_mse;
    let quantization_mse = (1.0 - clipping_fraction) * checked_square(step)? / 12.0;
    if !clipping_fraction.is_finite() || !clipping_mse.is_finite() || !quantization_mse.is_finite()
    {
        return Err("calibration interval error estimate overflows floating-point range".into());
    }
    Ok(DistributionMetrics {
        clipping_fraction,
        quantization_mse,
        clipping_mse,
    })
}

/// Mean integral of squared distance from a uniformly distributed value in
/// [start, end] to the selected clipping boundary.
fn uniform_squared_distance(
    start: f64,
    end: f64,
    boundary: f64,
    below: bool,
) -> Result<f64, String> {
    let width = end - start;
    let first_distance = if below {
        boundary - start
    } else {
        start - boundary
    };
    let last_distance = if below {
        boundary - end
    } else {
        end - boundary
    };
    let mean_square = (first_distance * first_distance
        + first_distance * last_distance
        + last_distance * last_distance)
        / 3.0;
    let integral = width * mean_square;
    if !integral.is_finite() || !width.is_finite() {
        return Err("clipping error overflows floating-point range".into());
    }
    Ok(integral)
}

fn checked_square(value: f64) -> Result<f64, String> {
    let square = value * value;
    if square.is_finite() {
        Ok(square)
    } else {
        Err("squared error overflows floating-point range".into())
    }
}

fn validate_histogram(edges: &[f64], counts: &[f64]) -> Result<(), String> {
    if counts.is_empty() || counts.len() > MAX_HISTOGRAM_BINS || edges.len() != counts.len() + 1 {
        return Err(format!(
            "histogram must contain 1..={MAX_HISTOGRAM_BINS} bins and one more edge than count"
        ));
    }
    for (index, edge) in edges.iter().enumerate() {
        if !edge.is_finite() {
            return Err("histogram edges must be finite".into());
        }
        if index > 0 {
            let width = *edge - edges[index - 1];
            if edge.partial_cmp(&edges[index - 1]) != Some(std::cmp::Ordering::Greater)
                || !width.is_finite()
            {
                return Err(
                    "histogram edges must be strictly increasing with finite bin widths".into(),
                );
            }
        }
    }
    if counts
        .iter()
        .any(|count| !count.is_finite() || *count < 0.0)
    {
        return Err("histogram counts must be finite and non-negative".into());
    }
    let largest = counts.iter().copied().fold(0.0_f64, f64::max);
    if largest == 0.0 {
        return Err("histogram must have positive total count".into());
    }
    Ok(())
}
