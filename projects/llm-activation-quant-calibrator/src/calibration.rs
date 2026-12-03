//! Deterministic, bounded activation calibration for integer quantizers.
//!
//! Calibration scans inputs once, retaining only a deterministic Algorithm R
//! reservoir per output group. Percentile and MSE modes work from that bounded
//! sample. The default reservoir seed is zero, so identical inputs and options
//! always produce identical parameters.

use serde::{Deserialize, Serialize};
use std::fmt;

use crate::input::HistogramData;

const MAX_VALUES: usize = 16_777_216;
const MAX_GROUPS: usize = 65_536;
const MAX_RESERVOIR_ENTRIES: usize = 1_048_576;
const MSE_LOW_QUANTILES: [f64; 6] = [0.0, 0.01, 0.025, 0.05, 0.10, 0.20];
const MSE_HIGH_QUANTILES: [f64; 6] = [0.80, 0.90, 0.95, 0.975, 0.99, 1.0];

/// The range selection strategy used to derive a quantizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationMethod {
    /// Use the observed minimum and maximum without clipping.
    MinMax,
    /// Trim equal tails to retain the configured central percentile.
    Percentile,
    /// Use a zero-centered range with equal positive and negative extent.
    Symmetric,
    /// Include zero and map the observed range across the integer code range.
    Asymmetric,
    /// Search a bounded grid of clipping intervals for minimum sample MSE.
    Mse,
}

/// Quantizer and grouping settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationOptions {
    /// Supported integer width: 4 or 8 bits.
    pub bits: u8,
    /// `true` uses two's-complement integer codes; `false` uses unsigned codes.
    pub signed: bool,
    pub method: CalibrationMethod,
    /// Channel axis. `None` selects one scale for the whole tensor.
    pub axis: Option<usize>,
    /// Number of channels per scale when `axis` is set. With no axis, values
    /// are grouped in flattened, consecutive blocks of this width.
    pub group_size: Option<usize>,
    /// Central percentile retained by percentile calibration, in [50, 100].
    pub percentile: f64,
    /// Maximum deterministic reservoir entries per group.
    pub reservoir_size: usize,
    /// Algorithm R seed. A seed of zero is the stable default.
    pub seed: u64,
}

impl Default for CalibrationOptions {
    fn default() -> Self {
        Self {
            bits: 8,
            signed: true,
            method: CalibrationMethod::MinMax,
            axis: None,
            group_size: None,
            percentile: 99.9,
            reservoir_size: 4096,
            seed: 0,
        }
    }
}

/// The scale layout produced by a calibration run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CalibrationGranularity {
    Tensor,
    Channel { axis: usize },
    Group { axis: Option<usize>, size: usize },
}

/// One independent quantizer range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupParams {
    pub group_index: usize,
    pub scale: f64,
    pub zero_point: i32,
    pub min: f32,
    pub max: f32,
    pub samples: u64,
}

/// Reconstruction statistics across all represented activations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorMetrics {
    pub saturation_rate: f64,
    pub mae: f64,
    pub mse: f64,
    pub cosine_similarity: f64,
    pub original_bytes: u64,
    /// Packed quantized values plus 8 bytes of scale/zero-point metadata per group.
    pub quantized_bytes: u64,
    /// `1 - quantized_bytes / original_bytes`; negative values are possible for
    /// very small tensors with many independent scales.
    pub memory_savings_ratio: f64,
}

/// Parameters and evidence for one quantization candidate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationReport {
    pub bits: u8,
    pub signed: bool,
    pub method: CalibrationMethod,
    pub granularity: CalibrationGranularity,
    pub groups: Vec<GroupParams>,
    pub metrics: ErrorMetrics,
    /// Histogram reports estimate reconstruction errors at bin centers.
    pub approximate_metrics: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalibrationError(pub String);

impl fmt::Display for CalibrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CalibrationError {}

#[derive(Debug, Clone, Copy)]
struct CodeRange {
    low: i32,
    high: i32,
}

#[derive(Debug, Clone, Copy)]
struct Quantizer {
    scale: f64,
    zero_point: i32,
    low: i32,
    high: i32,
}

#[derive(Debug, Clone, Copy)]
struct WeightedValue {
    value: f32,
    weight: u64,
}

#[derive(Debug)]
struct GroupAccumulator {
    min: f32,
    max: f32,
    count: u64,
    reservoir: Vec<f32>,
    rng: SplitMix64,
}

impl GroupAccumulator {
    fn new(capacity: usize, seed: u64) -> Self {
        Self {
            min: f32::INFINITY,
            max: f32::NEG_INFINITY,
            count: 0,
            reservoir: Vec::with_capacity(capacity),
            rng: SplitMix64(seed),
        }
    }

    fn push(&mut self, value: f32, capacity: usize) -> Result<(), CalibrationError> {
        self.min = self.min.min(value);
        self.max = self.max.max(value);
        self.count = self
            .count
            .checked_add(1)
            .ok_or_else(|| CalibrationError("activation count overflow".into()))?;
        if self.reservoir.len() < capacity {
            self.reservoir.push(value);
        } else {
            // Algorithm R: choose uniformly among the first `count` observations.
            let replacement = self.rng.random_below(self.count);
            if replacement < capacity as u64 {
                self.reservoir[replacement as usize] = value;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn random_below(&mut self, upper: u64) -> u64 {
        debug_assert!(upper > 0);
        // Reject the short prefix whose size would bias modulo reduction.
        let rejection_threshold = upper.wrapping_neg() % upper;
        loop {
            let candidate = self.next_u64();
            if candidate >= rejection_threshold {
                return candidate % upper;
            }
        }
    }
}

/// Calibrate values in row-major order. The input slice is scanned for exact
/// extrema and metrics; percentile and MSE retain only bounded deterministic
/// reservoirs per group.
pub fn calibrate(
    values: &[f32],
    shape: &[usize],
    options: &CalibrationOptions,
) -> Result<CalibrationReport, CalibrationError> {
    let layout = validate_layout(values.len(), shape, options)?;
    if values.len() > MAX_VALUES {
        return Err(CalibrationError(format!(
            "activation count {} exceeds the bounded limit {MAX_VALUES}",
            values.len()
        )));
    }
    if values.is_empty() {
        return Err(CalibrationError("activation data is empty".into()));
    }
    let capacity = reservoir_capacity(options.reservoir_size, layout.group_count)?;
    let mut accumulators = (0..layout.group_count)
        .map(|group| {
            GroupAccumulator::new(
                capacity,
                options.seed ^ (group as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93),
            )
        })
        .collect::<Vec<_>>();
    for (index, value) in values.iter().copied().enumerate() {
        if !value.is_finite() {
            return Err(CalibrationError(format!(
                "activation value at index {index} is not finite"
            )));
        }
        let group = layout.group_for(index);
        accumulators[group].push(value, capacity)?;
    }

    let groups = accumulators
        .iter()
        .enumerate()
        .map(|(index, accumulator)| {
            let weighted = accumulator
                .reservoir
                .iter()
                .copied()
                .map(|value| WeightedValue { value, weight: 1 })
                .collect::<Vec<_>>();
            let quantizer = derive_quantizer(&weighted, accumulator.min, accumulator.max, options)?;
            Ok(GroupParams {
                group_index: index,
                scale: quantizer.scale,
                zero_point: quantizer.zero_point,
                min: accumulator.min,
                max: accumulator.max,
                samples: accumulator.count,
            })
        })
        .collect::<Result<Vec<_>, CalibrationError>>()?;
    let quantizers = groups
        .iter()
        .map(|group| Quantizer {
            scale: group.scale,
            zero_point: group.zero_point,
            low: code_range(options).low,
            high: code_range(options).high,
        })
        .collect::<Vec<_>>();
    let metrics = evaluate_samples(values, &layout, &quantizers, options.bits)?;
    Ok(CalibrationReport {
        bits: options.bits,
        signed: options.signed,
        method: options.method,
        granularity: layout.granularity,
        groups,
        metrics,
        approximate_metrics: false,
    })
}

/// Calibrate pre-aggregated histograms. `counts` are interpreted as channel-major
/// rows of `bins` counts. Each bin is represented by its center, and all errors
/// are count-weighted estimates. For a tensor-wide histogram use `axis: None`;
/// for per-channel or grouped scales use one row per `shape[axis]` channel.
pub fn calibrate_histogram(
    histogram: &HistogramData,
    options: &CalibrationOptions,
) -> Result<CalibrationReport, CalibrationError> {
    let bin_count = histogram.bins;
    if bin_count == 0 {
        return Err(CalibrationError(
            "histogram must contain at least one bin".into(),
        ));
    }
    if !histogram.min.is_finite() || !histogram.max.is_finite() || histogram.min > histogram.max {
        return Err(CalibrationError(
            "histogram range must be finite and min must not exceed max".into(),
        ));
    }
    if histogram.version != 1 {
        return Err(CalibrationError(format!(
            "unsupported histogram schema version {}",
            histogram.version
        )));
    }
    if histogram.shape.is_empty() || histogram.shape.contains(&0) {
        return Err(CalibrationError(
            "histogram shape must have nonzero dimensions".into(),
        ));
    }
    let expected_shape_values = histogram
        .shape
        .iter()
        .try_fold(1usize, |product, dimension| product.checked_mul(*dimension));
    if expected_shape_values.is_none() {
        return Err(CalibrationError("histogram shape product overflows".into()));
    }
    if histogram
        .axis
        .is_some_and(|axis| axis >= histogram.shape.len())
    {
        return Err(CalibrationError(
            "histogram axis is outside its shape".into(),
        ));
    }
    if options.axis.is_none() && options.group_size.is_some() {
        return Err(CalibrationError(
            "grouped histogram calibration requires an explicit channel axis".into(),
        ));
    }
    if let Some(axis) = options.axis {
        if histogram.axis != Some(axis) {
            return Err(CalibrationError(
                "per-channel histogram calibration requires matching source channel rows".into(),
            ));
        }
    }
    if let Some(axis) = histogram.axis {
        if options.group_size.is_some() && options.group_size == Some(0) {
            return Err(CalibrationError(
                "group_size must be greater than zero".into(),
            ));
        }
        let channels = histogram.shape[axis];
        let expected_counts = channels
            .checked_mul(bin_count)
            .ok_or_else(|| CalibrationError("histogram channel/bin count overflows".into()))?;
        if histogram.counts.len() != expected_counts {
            return Err(CalibrationError(format!(
                "histogram has {} counts; expected {expected_counts} channel-major counts",
                histogram.counts.len()
            )));
        }
    } else {
        if options.axis.is_some() {
            return Err(CalibrationError(
                "per-channel calibration requires channel-axis histogram rows".into(),
            ));
        }
        if options.group_size.is_some() {
            return Err(CalibrationError(
                "grouped histogram calibration requires channel-axis histogram rows".into(),
            ));
        }
        if histogram.counts.len() != bin_count {
            return Err(CalibrationError(format!(
                "tensor histogram has {} counts; expected {bin_count}",
                histogram.counts.len()
            )));
        }
    }
    if histogram
        .counts
        .iter()
        .any(|count| *count > histogram.sample_budget as u64)
    {
        return Err(CalibrationError(
            "a histogram bin count exceeds the declared sample budget".into(),
        ));
    }
    let total_count = histogram
        .counts
        .iter()
        .try_fold(0u64, |total, count| total.checked_add(*count));
    let total_count =
        total_count.ok_or_else(|| CalibrationError("histogram count overflow".into()))?;
    if total_count == 0 {
        return Err(CalibrationError("histogram has zero total count".into()));
    }
    histogram
        .validate()
        .map_err(|error| CalibrationError(error.to_string()))?;
    if total_count > histogram.sample_budget as u64 {
        return Err(CalibrationError(format!(
            "histogram total {total_count} exceeds sample budget {}",
            histogram.sample_budget
        )));
    }
    if total_count > MAX_VALUES as u64 {
        return Err(CalibrationError(format!(
            "histogram sample count {total_count} exceeds the bounded limit {MAX_VALUES}"
        )));
    }
    validate_options(options)?;

    let source_channel_count = histogram.axis.map_or(1, |axis| histogram.shape[axis]);
    // Tensor-wide output can merge channel-major histogram rows. Per-channel
    // and grouped output preserve the source axis and require those rows above.
    let group_count = if options.axis.is_none() {
        1
    } else if let Some(size) = options.group_size {
        source_channel_count.div_ceil(size)
    } else {
        source_channel_count
    };
    if group_count > MAX_GROUPS {
        return Err(CalibrationError(format!(
            "group count {group_count} exceeds the bounded limit {MAX_GROUPS}"
        )));
    }
    let bin_width = (histogram.max as f64 - histogram.min as f64) / bin_count as f64;
    let mut grouped = vec![vec![0u64; bin_count]; group_count];
    for channel in 0..source_channel_count {
        let group = if options.axis.is_none() {
            0
        } else if let Some(size) = options.group_size {
            channel / size
        } else {
            channel
        };
        let source_offset = channel * bin_count;
        for bin in 0..bin_count {
            grouped[group][bin] = grouped[group][bin]
                .checked_add(histogram.counts[source_offset + bin])
                .ok_or_else(|| CalibrationError("grouped histogram count overflow".into()))?;
        }
    }
    let mut weighted_groups = Vec::with_capacity(group_count);
    let mut params = Vec::with_capacity(group_count);
    for (group_index, counts) in grouped.iter().enumerate() {
        let samples = counts
            .iter()
            .try_fold(0u64, |total, count| total.checked_add(*count));
        let samples = samples.ok_or_else(|| CalibrationError("group count overflow".into()))?;
        if samples == 0 {
            return Err(CalibrationError(format!(
                "histogram group {group_index} has zero total count"
            )));
        }
        let mut weighted = Vec::new();
        let mut group_min = f32::INFINITY;
        let mut group_max = f32::NEG_INFINITY;
        for (bin, count) in counts.iter().copied().enumerate() {
            if count == 0 {
                continue;
            }
            let center = if bin_width == 0.0 {
                histogram.min
            } else {
                (histogram.min as f64 + (bin as f64 + 0.5) * bin_width) as f32
            };
            group_min = group_min.min(center);
            group_max = group_max.max(center);
            weighted.push(WeightedValue {
                value: center,
                weight: count,
            });
        }
        let quantizer = derive_quantizer(&weighted, group_min, group_max, options)?;
        params.push(GroupParams {
            group_index,
            scale: quantizer.scale,
            zero_point: quantizer.zero_point,
            min: group_min,
            max: group_max,
            samples,
        });
        weighted_groups.push(weighted);
    }
    let quantizers = params
        .iter()
        .map(|group| Quantizer {
            scale: group.scale,
            zero_point: group.zero_point,
            low: code_range(options).low,
            high: code_range(options).high,
        })
        .collect::<Vec<_>>();
    let metrics = evaluate_histogram(&weighted_groups, &quantizers, options.bits)?;
    let granularity = match (options.axis, options.group_size) {
        (None, None) => CalibrationGranularity::Tensor,
        (Some(axis), None) => CalibrationGranularity::Channel { axis },
        (axis, Some(size)) => CalibrationGranularity::Group { axis, size },
    };
    Ok(CalibrationReport {
        bits: options.bits,
        signed: options.signed,
        method: options.method,
        granularity,
        groups: params,
        metrics,
        approximate_metrics: true,
    })
}

#[derive(Debug, Clone, Copy)]
struct Layout {
    group_count: usize,
    axis: Option<usize>,
    channel_count: usize,
    channel_stride: usize,
    group_size: Option<usize>,
    granularity: CalibrationGranularity,
}

impl Layout {
    fn group_for(&self, index: usize) -> usize {
        let channel = if self.axis.is_none() && self.group_size.is_none() {
            0
        } else if self.axis.is_some() {
            (index / self.channel_stride) % self.channel_count
        } else {
            index
        };
        self.group_size.map_or(channel, |size| channel / size)
    }
}

fn validate_layout(
    value_count: usize,
    shape: &[usize],
    options: &CalibrationOptions,
) -> Result<Layout, CalibrationError> {
    validate_options(options)?;
    if shape.is_empty() || shape.contains(&0) {
        return Err(CalibrationError(
            "shape must have at least one nonzero dimension".into(),
        ));
    }
    let shape_count = shape
        .iter()
        .try_fold(1usize, |product, dimension| product.checked_mul(*dimension));
    let shape_count =
        shape_count.ok_or_else(|| CalibrationError("shape product overflows".into()))?;
    if shape_count != value_count {
        return Err(CalibrationError(format!(
            "shape contains {shape_count} elements but received {value_count} values"
        )));
    }
    let axis = options.axis;
    if axis.is_some_and(|axis| axis >= shape.len()) {
        return Err(CalibrationError("axis is outside the tensor shape".into()));
    }
    let channel_count = axis.map_or(1, |axis| shape[axis]);
    let group_size = options.group_size;
    let group_count = if let Some(size) = group_size {
        if axis.is_none() {
            value_count.div_ceil(size)
        } else {
            channel_count.div_ceil(size)
        }
    } else {
        channel_count
    };
    if group_count == 0 || group_count > MAX_GROUPS {
        return Err(CalibrationError(format!(
            "group count {group_count} is outside the supported range 1..={MAX_GROUPS}"
        )));
    }
    let channel_stride = axis.map_or(1, |axis| {
        shape[axis + 1..]
            .iter()
            .copied()
            .fold(1usize, usize::saturating_mul)
    });
    let granularity = match (axis, group_size) {
        (None, None) => CalibrationGranularity::Tensor,
        (Some(axis), None) => CalibrationGranularity::Channel { axis },
        (axis, Some(size)) => CalibrationGranularity::Group { axis, size },
    };
    Ok(Layout {
        group_count,
        axis,
        channel_count,
        channel_stride,
        group_size,
        granularity,
    })
}

fn validate_options(options: &CalibrationOptions) -> Result<(), CalibrationError> {
    if options.bits != 4 && options.bits != 8 {
        return Err(CalibrationError("bits must be either 4 or 8".into()));
    }
    if !options.percentile.is_finite() || !(50.0..=100.0).contains(&options.percentile) {
        return Err(CalibrationError(
            "percentile must be finite and between 50 and 100 inclusive".into(),
        ));
    }
    if options.reservoir_size == 0 {
        return Err(CalibrationError(
            "reservoir_size must be greater than zero".into(),
        ));
    }
    if options.group_size == Some(0) {
        return Err(CalibrationError(
            "group_size must be greater than zero".into(),
        ));
    }
    Ok(())
}

fn reservoir_capacity(requested: usize, groups: usize) -> Result<usize, CalibrationError> {
    if groups == 0 || groups > MAX_GROUPS {
        return Err(CalibrationError(format!(
            "group count {groups} is outside the supported range 1..={MAX_GROUPS}"
        )));
    }
    let capacity = requested.min((MAX_RESERVOIR_ENTRIES / groups).max(1));
    Ok(capacity)
}

fn code_range(options: &CalibrationOptions) -> CodeRange {
    if options.signed {
        let high = (1i32 << (options.bits - 1)) - 1;
        CodeRange {
            low: -(1i32 << (options.bits - 1)),
            high,
        }
    } else {
        CodeRange {
            low: 0,
            high: (1i32 << options.bits) - 1,
        }
    }
}

fn derive_quantizer(
    sample: &[WeightedValue],
    observed_min: f32,
    observed_max: f32,
    options: &CalibrationOptions,
) -> Result<Quantizer, CalibrationError> {
    if sample.is_empty() {
        return Err(CalibrationError("cannot calibrate an empty group".into()));
    }
    let (mut low, mut high) = match options.method {
        CalibrationMethod::MinMax => (observed_min as f64, observed_max as f64),
        CalibrationMethod::Asymmetric => (
            (observed_min as f64).min(0.0),
            (observed_max as f64).max(0.0),
        ),
        CalibrationMethod::Symmetric => {
            let extent = (observed_min as f64).abs().max((observed_max as f64).abs());
            (-extent, extent)
        }
        CalibrationMethod::Percentile => {
            let tail = (100.0 - options.percentile) / 200.0;
            let mut range = (
                weighted_quantile(sample, tail),
                weighted_quantile(sample, 1.0 - tail),
            );
            if range.0 > 0.0 {
                range.0 = 0.0;
            }
            if range.1 < 0.0 {
                range.1 = 0.0;
            }
            range
        }
        CalibrationMethod::Mse => {
            mse_range(sample, observed_min as f64, observed_max as f64, options)?
        }
    };
    if low > high {
        return Err(CalibrationError("calibration range is inverted".into()));
    }
    // A constant or all-zero range still needs a finite, nonzero scale.
    if low == high {
        if low > 0.0 {
            low = 0.0;
        } else if high < 0.0 {
            high = 0.0;
        } else if options.signed {
            low = -1.0;
            high = 1.0;
        } else {
            high = 1.0;
        }
    }
    let range = code_range(options);
    if options.method == CalibrationMethod::Symmetric {
        let zero_point = if options.signed {
            0
        } else {
            ((range.low + range.high + 1) / 2).clamp(range.low, range.high)
        };
        let positive_codes = (zero_point - range.low).min(range.high - zero_point) as f64;
        let extent = low.abs().max(high.abs());
        let scale = finite_scale(extent / positive_codes.max(1.0));
        return Ok(Quantizer {
            scale,
            zero_point,
            low: range.low,
            high: range.high,
        });
    }
    let scale = finite_scale((high - low) / (range.high - range.low) as f64);
    let zero_point = ((range.low as f64 - low / scale).round() as i64)
        .clamp(range.low as i64, range.high as i64) as i32;
    Ok(Quantizer {
        scale,
        zero_point,
        low: range.low,
        high: range.high,
    })
}

fn finite_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn mse_range(
    sample: &[WeightedValue],
    observed_min: f64,
    observed_max: f64,
    options: &CalibrationOptions,
) -> Result<(f64, f64), CalibrationError> {
    if observed_min == observed_max {
        return Ok((observed_min, observed_max));
    }
    let mut candidates_low = MSE_LOW_QUANTILES
        .iter()
        .map(|quantile| weighted_quantile(sample, *quantile))
        .collect::<Vec<_>>();
    candidates_low.push(observed_min);
    let mut candidates_high = MSE_HIGH_QUANTILES
        .iter()
        .map(|quantile| weighted_quantile(sample, *quantile))
        .collect::<Vec<_>>();
    candidates_high.push(observed_max);
    candidates_low.sort_by(f64::total_cmp);
    candidates_low.dedup_by(|left, right| left.to_bits() == right.to_bits());
    candidates_high.sort_by(f64::total_cmp);
    candidates_high.dedup_by(|left, right| left.to_bits() == right.to_bits());
    let mut best: Option<(f64, f64, f64)> = None;
    for low in candidates_low.iter().copied() {
        for high in candidates_high.iter().copied() {
            if low >= high {
                continue;
            }
            let (candidate_low, candidate_high) = if options.signed {
                (low, high)
            } else {
                (low.min(0.0), high.max(0.0))
            };
            if candidate_low >= candidate_high {
                continue;
            }
            let quantizer = make_asymmetric(candidate_low, candidate_high, options);
            let mut error = 0.0;
            let mut weight_total = 0.0;
            for entry in sample {
                let reconstructed = reconstruct(entry.value, quantizer);
                let delta = entry.value as f64 - reconstructed;
                error += delta * delta * entry.weight as f64;
                weight_total += entry.weight as f64;
            }
            let mse = error / weight_total.max(1.0);
            if best.is_none_or(|(best_mse, _, _)| mse < best_mse) {
                best = Some((mse, candidate_low, candidate_high));
            }
        }
    }
    best.map(|(_, low, high)| (low, high))
        .ok_or_else(|| CalibrationError("MSE search could not find a valid clipping range".into()))
}

fn make_asymmetric(low: f64, high: f64, options: &CalibrationOptions) -> Quantizer {
    let range = code_range(options);
    let (low, high) = if low == high {
        if options.signed {
            let extent = low.abs().max(1.0);
            (-extent, extent)
        } else if low == 0.0 {
            (0.0, 1.0)
        } else {
            (0.0, high.max(1.0))
        }
    } else {
        (low, high)
    };
    let scale = finite_scale((high - low) / (range.high - range.low) as f64);
    let zero_point = ((range.low as f64 - low / scale).round() as i64)
        .clamp(range.low as i64, range.high as i64) as i32;
    Quantizer {
        scale,
        zero_point,
        low: range.low,
        high: range.high,
    }
}

fn weighted_quantile(sample: &[WeightedValue], quantile: f64) -> f64 {
    let mut ordered = sample
        .iter()
        .filter(|entry| entry.weight > 0)
        .copied()
        .collect::<Vec<_>>();
    ordered.sort_by(|left, right| left.value.total_cmp(&right.value));
    let total = ordered
        .iter()
        .map(|entry| entry.weight as u128)
        .sum::<u128>();
    if ordered.is_empty() || total == 0 {
        return 0.0;
    }
    let q = quantile.clamp(0.0, 1.0);
    let target = (q * total.saturating_sub(1) as f64).floor() as u128;
    let mut cumulative = 0u128;
    for entry in ordered {
        cumulative += entry.weight as u128;
        if cumulative > target {
            return entry.value as f64;
        }
    }
    sample.last().map_or(0.0, |entry| entry.value as f64)
}

fn evaluate_samples(
    values: &[f32],
    layout: &Layout,
    quantizers: &[Quantizer],
    bits: u8,
) -> Result<ErrorMetrics, CalibrationError> {
    let mut sum_absolute = 0.0;
    let mut sum_squared = 0.0;
    let mut dot = 0.0;
    let mut original_norm = 0.0;
    let mut reconstructed_norm = 0.0;
    let mut saturated = 0u64;
    for (index, value) in values.iter().copied().enumerate() {
        let quantizer = quantizers[layout.group_for(index)];
        let raw_code = value as f64 / quantizer.scale + quantizer.zero_point as f64;
        if raw_code < quantizer.low as f64 || raw_code > quantizer.high as f64 {
            saturated += 1;
        }
        let reconstructed = reconstruct(value, quantizer);
        let delta = value as f64 - reconstructed;
        sum_absolute += delta.abs();
        sum_squared += delta * delta;
        dot += value as f64 * reconstructed;
        original_norm += (value as f64).powi(2);
        reconstructed_norm += reconstructed.powi(2);
    }
    let count = values.len() as f64;
    let quantized_bytes = packed_bytes(values.len(), bits, quantizers.len())?;
    let original_bytes = byte_count(values.len(), 4)?;
    let similarity = cosine_similarity(dot, original_norm, reconstructed_norm);
    Ok(ErrorMetrics {
        saturation_rate: saturated as f64 / count,
        mae: sum_absolute / count,
        mse: sum_squared / count,
        cosine_similarity: similarity,
        original_bytes,
        quantized_bytes,
        memory_savings_ratio: 1.0 - quantized_bytes as f64 / original_bytes as f64,
    })
}

fn evaluate_histogram(
    groups: &[Vec<WeightedValue>],
    quantizers: &[Quantizer],
    bits: u8,
) -> Result<ErrorMetrics, CalibrationError> {
    let mut sum_absolute = 0.0;
    let mut sum_squared = 0.0;
    let mut dot = 0.0;
    let mut original_norm = 0.0;
    let mut reconstructed_norm = 0.0;
    let mut saturated = 0u64;
    let mut count = 0u64;
    for (entries, quantizer) in groups.iter().zip(quantizers.iter().copied()) {
        for entry in entries {
            let raw_code = entry.value as f64 / quantizer.scale + quantizer.zero_point as f64;
            if raw_code < quantizer.low as f64 || raw_code > quantizer.high as f64 {
                saturated = saturated
                    .checked_add(entry.weight)
                    .ok_or_else(|| CalibrationError("saturation count overflow".into()))?;
            }
            let reconstructed = reconstruct(entry.value, quantizer);
            let weight = entry.weight as f64;
            let delta = entry.value as f64 - reconstructed;
            sum_absolute += delta.abs() * weight;
            sum_squared += delta * delta * weight;
            dot += entry.value as f64 * reconstructed * weight;
            original_norm += (entry.value as f64).powi(2) * weight;
            reconstructed_norm += reconstructed.powi(2) * weight;
            count = count
                .checked_add(entry.weight)
                .ok_or_else(|| CalibrationError("histogram sample count overflow".into()))?;
        }
    }
    if count == 0 {
        return Err(CalibrationError("histogram has zero total count".into()));
    }
    let quantized_bytes = packed_bytes(count as usize, bits, quantizers.len())?;
    let original_bytes = byte_count(count as usize, 4)?;
    Ok(ErrorMetrics {
        saturation_rate: saturated as f64 / count as f64,
        mae: sum_absolute / count as f64,
        mse: sum_squared / count as f64,
        cosine_similarity: cosine_similarity(dot, original_norm, reconstructed_norm),
        original_bytes,
        quantized_bytes,
        memory_savings_ratio: 1.0 - quantized_bytes as f64 / original_bytes as f64,
    })
}

fn reconstruct(value: f32, quantizer: Quantizer) -> f64 {
    let raw = value as f64 / quantizer.scale + quantizer.zero_point as f64;
    let code = raw
        .round()
        .clamp(quantizer.low as f64, quantizer.high as f64);
    (code - quantizer.zero_point as f64) * quantizer.scale
}

fn cosine_similarity(dot: f64, original_norm: f64, reconstructed_norm: f64) -> f64 {
    let denominator = original_norm.sqrt() * reconstructed_norm.sqrt();
    if denominator == 0.0 {
        if original_norm == 0.0 && reconstructed_norm == 0.0 {
            1.0
        } else {
            0.0
        }
    } else {
        (dot / denominator).clamp(-1.0, 1.0)
    }
}

fn packed_bytes(count: usize, bits: u8, groups: usize) -> Result<u64, CalibrationError> {
    let bit_count = count
        .checked_mul(bits as usize)
        .ok_or_else(|| CalibrationError("quantized byte count overflow".into()))?;
    let payload = bit_count.div_ceil(8);
    let metadata = groups
        .checked_mul(8)
        .ok_or_else(|| CalibrationError("quantizer metadata size overflow".into()))?;
    payload
        .checked_add(metadata)
        .ok_or_else(|| CalibrationError("quantized byte count overflow".into()))?
        .try_into()
        .map_err(|_| CalibrationError("quantized byte count does not fit u64".into()))
}

fn byte_count(count: usize, bytes_per_value: usize) -> Result<u64, CalibrationError> {
    count
        .checked_mul(bytes_per_value)
        .ok_or_else(|| CalibrationError("original byte count overflow".into()))?
        .try_into()
        .map_err(|_| CalibrationError("original byte count does not fit u64".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(method: CalibrationMethod, bits: u8) -> CalibrationOptions {
        CalibrationOptions {
            method,
            bits,
            ..CalibrationOptions::default()
        }
    }

    #[test]
    fn deterministic_reservoir_and_quantization_metrics() {
        let values = (0..20_000)
            .map(|index| ((index as f32 * 0.17).sin()) * 3.0)
            .collect::<Vec<_>>();
        let options = CalibrationOptions {
            method: CalibrationMethod::Mse,
            reservoir_size: 256,
            ..CalibrationOptions::default()
        };
        let left = calibrate(&values, &[values.len()], &options).unwrap();
        let right = calibrate(&values, &[values.len()], &options).unwrap();
        assert_eq!(left, right);
        assert!(left.metrics.mse.is_finite());
        assert!(left.metrics.saturation_rate <= 1.0);
        assert!(left.groups[0].scale > 0.0);
    }

    #[test]
    fn supports_channel_and_group_ranges_and_constant_values() {
        let values = [0.0, 0.0, 2.0, 2.0, -8.0, -8.0, 0.5, 0.5];
        let per_channel = CalibrationOptions {
            axis: Some(0),
            ..base(CalibrationMethod::Symmetric, 4)
        };
        let report = calibrate(&values, &[4, 2], &per_channel).unwrap();
        assert_eq!(report.groups.len(), 4);
        assert!(report
            .groups
            .iter()
            .all(|group| group.scale.is_finite() && group.scale > 0.0));

        let grouped = CalibrationOptions {
            axis: Some(0),
            group_size: Some(2),
            method: CalibrationMethod::Asymmetric,
            ..CalibrationOptions::default()
        };
        let report = calibrate(&values, &[4, 2], &grouped).unwrap();
        assert_eq!(report.groups.len(), 2);
        assert_eq!(
            report.granularity,
            CalibrationGranularity::Group {
                axis: Some(0),
                size: 2
            }
        );
    }

    #[test]
    fn rejects_invalid_bounds_and_non_finite_data() {
        let options = CalibrationOptions {
            percentile: 49.0,
            ..CalibrationOptions::default()
        };
        assert!(calibrate(&[1.0], &[1], &options).is_err());
        assert!(calibrate(&[f32::NAN], &[1], &CalibrationOptions::default()).is_err());
        assert!(calibrate(&[1.0], &[2], &CalibrationOptions::default()).is_err());
    }

    #[test]
    fn histogram_metrics_are_weighted_and_empty_histograms_fail() {
        let histogram = HistogramData {
            version: 1,
            shape: vec![4],
            axis: None,
            signedness: crate::input::Signedness::Signed,
            sample_budget: 6,
            bins: 3,
            min: -1.0,
            max: 2.0,
            counts: vec![1, 4, 1],
        };
        let report = calibrate_histogram(&histogram, &CalibrationOptions::default()).unwrap();
        assert!(report.approximate_metrics);
        assert_eq!(report.groups[0].samples, 6);
        assert!(report.metrics.mse.is_finite());

        let empty = HistogramData {
            counts: vec![0, 0, 0],
            sample_budget: 0,
            ..histogram
        };
        assert!(calibrate_histogram(&empty, &CalibrationOptions::default()).is_err());
    }

    #[test]
    fn channel_histograms_can_collapse_to_tensor_wide_and_mse_handles_constants() {
        let histogram = HistogramData {
            version: 1,
            shape: vec![2, 2],
            axis: Some(1),
            signedness: crate::input::Signedness::Signed,
            sample_budget: 4,
            bins: 2,
            min: -1.0,
            max: 1.0,
            counts: vec![1, 1, 0, 2],
        };
        let report = calibrate_histogram(&histogram, &CalibrationOptions::default()).unwrap();
        assert_eq!(report.granularity, CalibrationGranularity::Tensor);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].samples, 4);

        let options = CalibrationOptions {
            method: CalibrationMethod::Mse,
            ..CalibrationOptions::default()
        };
        let constant = calibrate(&[12.0; 4], &[4], &options).unwrap();
        assert!(constant.metrics.mse < 1e-10);
    }
}
