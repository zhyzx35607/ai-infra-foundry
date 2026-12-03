use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};

pub const SCHEMA_VERSION: u32 = 2;
pub const MAX_DIMENSION: usize = 2_000_000;
pub const MAX_HISTOGRAM_CELLS: usize = 2_000_000;
pub const MAX_TOTAL_HISTOGRAM_CELLS: usize = 16_000_000;
pub const MAX_TOTAL_HISTOGRAMS: usize = 500_000;
pub const MAX_PROJECTIONS: usize = 1_024;
pub const MAX_SLICES: usize = 1_024;
pub const MAX_LABEL_BYTES: usize = 128;
pub const MAX_LINE_BYTES: usize = 1_000_000;
const DEFAULT_MAX_SLICES: usize = 64;
const MAX_BINS: usize = 4_096;
const MMD_SUPPORT_BINS: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Moments {
    pub count: u64,
    pub mean: f64,
    m2: f64,
}

impl Moments {
    fn add(&mut self, value: f64) {
        self.count += 1;
        let delta = value - self.mean;
        self.mean += delta / self.count as f64;
        self.m2 += delta * (value - self.mean);
    }

    fn can_add(&self, value: f64) -> bool {
        if !value.is_finite() || self.count == u64::MAX {
            return false;
        }
        let next_count = self.count + 1;
        let delta = value - self.mean;
        let next_mean = self.mean + delta / next_count as f64;
        let next_m2 = self.m2 + delta * (value - next_mean);
        next_mean.is_finite() && next_m2.is_finite()
    }

    pub fn variance(&self) -> f64 {
        if self.count > 1 {
            (self.m2 / (self.count - 1) as f64).max(0.0)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Histogram {
    pub low: f64,
    pub high: f64,
    pub counts: Vec<u64>,
    pub underflow: u64,
    pub overflow: u64,
}

impl Histogram {
    fn new(low: f64, high: f64, bins: usize) -> Self {
        Self {
            low,
            high,
            counts: vec![0; bins],
            underflow: 0,
            overflow: 0,
        }
    }

    fn add(&mut self, value: f64) {
        if value < self.low {
            self.underflow += 1;
        } else if value > self.high {
            self.overflow += 1;
        } else {
            let index = (((value - self.low) / (self.high - self.low) * self.counts.len() as f64)
                as usize)
                .min(self.counts.len() - 1);
            self.counts[index] += 1;
        }
    }

    pub fn total(&self) -> u64 {
        self.counts.iter().fold(
            self.underflow.saturating_add(self.overflow),
            |total, count| total.saturating_add(*count),
        )
    }

    pub fn quantile(&self, q: f64) -> Option<f64> {
        let total = self.total();
        if total == 0 || !q.is_finite() || !(0.0..=1.0).contains(&q) {
            return None;
        }
        let rank = q * (total - 1) as f64;
        if rank < self.underflow as f64 {
            return Some(self.low);
        }
        let mut before = self.underflow;
        let width = (self.high - self.low) / self.counts.len() as f64;
        for (index, count) in self.counts.iter().enumerate() {
            let after = before.saturating_add(*count);
            if rank < after as f64 {
                let within = rank - before as f64;
                let fraction = ((within + 0.5) / *count as f64).clamp(0.0, 1.0);
                return Some(self.low + (index as f64 + fraction) * width);
            }
            before = after;
        }
        Some(self.high)
    }

    pub fn cdf_distance(&self, other: &Self) -> f64 {
        if !same_histogram_geometry(self, other) {
            return 0.0;
        }
        let (total_a, total_b) = (self.total(), other.total());
        if total_a == 0 || total_b == 0 {
            return 0.0;
        }
        let (mut cumulative_a, mut cumulative_b) = (
            self.underflow as f64 / total_a as f64,
            other.underflow as f64 / total_b as f64,
        );
        let mut distance = (cumulative_a - cumulative_b).abs();
        for (count_a, count_b) in self.counts.iter().zip(&other.counts) {
            cumulative_a += *count_a as f64 / total_a as f64;
            cumulative_b += *count_b as f64 / total_b as f64;
            distance = distance.max((cumulative_a - cumulative_b).abs());
        }
        distance
    }

    fn psi(&self, other: &Self) -> f64 {
        if !same_histogram_geometry(self, other) {
            return 0.0;
        }
        let counts_a = self.all_counts();
        let counts_b = other.all_counts();
        let total_a = self.total() as f64;
        let total_b = other.total() as f64;
        if total_a == 0.0 || total_b == 0.0 {
            return 0.0;
        }
        let categories = counts_a.len() as f64;
        let mut result = 0.0;
        for (count_a, count_b) in counts_a.iter().zip(counts_b) {
            let probability_a = (*count_a as f64 + 1e-6) / (total_a + categories * 1e-6);
            let probability_b = (count_b as f64 + 1e-6) / (total_b + categories * 1e-6);
            result += (probability_b - probability_a) * (probability_b / probability_a).ln();
        }
        result.max(0.0)
    }

    // The tails are represented at the nearest histogram boundary. This makes
    // the distance finite while preserving a deterministic fixed-memory sketch.
    fn wasserstein(&self, other: &Self) -> f64 {
        if !same_histogram_geometry(self, other) {
            return 0.0;
        }
        let (total_a, total_b) = (self.total(), other.total());
        if total_a == 0 || total_b == 0 {
            return 0.0;
        }
        let mut cumulative_a = self.underflow as f64 / total_a as f64;
        let mut cumulative_b = other.underflow as f64 / total_b as f64;
        let width = (self.high - self.low) / self.counts.len() as f64;
        let mut distance = 0.0;
        for (count_a, count_b) in self.counts.iter().zip(&other.counts) {
            distance += (cumulative_a - cumulative_b).abs() * width;
            cumulative_a += *count_a as f64 / total_a as f64;
            cumulative_b += *count_b as f64 / total_b as f64;
        }
        distance
    }

    fn mmd(&self, other: &Self) -> f64 {
        if !same_histogram_geometry(self, other) {
            return 0.0;
        }
        let support_a = self.reduced_support();
        let support_b = other.reduced_support();
        if support_a.is_empty() || support_b.is_empty() {
            return 0.0;
        }
        let bandwidth = ((self.high - self.low) / 8.0).max(f64::EPSILON);
        let within_a = kernel_expectation(&support_a, &support_a, bandwidth);
        let within_b = kernel_expectation(&support_b, &support_b, bandwidth);
        let cross = kernel_expectation(&support_a, &support_b, bandwidth);
        (within_a + within_b - 2.0 * cross).max(0.0).sqrt()
    }

    fn all_counts(&self) -> Vec<u64> {
        let mut result = Vec::with_capacity(self.counts.len() + 2);
        result.push(self.underflow);
        result.extend_from_slice(&self.counts);
        result.push(self.overflow);
        result
    }

    fn reduced_support(&self) -> Vec<(f64, f64)> {
        let total = self.total();
        if total == 0 {
            return Vec::new();
        }
        let groups = self.counts.len().min(MMD_SUPPORT_BINS);
        let mut grouped = vec![0u64; groups];
        for (index, count) in self.counts.iter().enumerate() {
            let group = index * groups / self.counts.len();
            grouped[group] += count;
        }
        let mut support = Vec::with_capacity(groups + 2);
        if self.underflow > 0 {
            support.push((self.low, self.underflow as f64 / total as f64));
        }
        let group_width = (self.high - self.low) / groups as f64;
        for (index, count) in grouped.iter().enumerate() {
            if *count > 0 {
                let center = self.low + (index as f64 + 0.5) * group_width;
                support.push((center, *count as f64 / total as f64));
            }
        }
        if self.overflow > 0 {
            support.push((self.high, self.overflow as f64 / total as f64));
        }
        support
    }
}

fn kernel_expectation(a: &[(f64, f64)], b: &[(f64, f64)], bandwidth: f64) -> f64 {
    let mut result = 0.0;
    for (value_a, weight_a) in a {
        for (value_b, weight_b) in b {
            let normalized = (value_a - value_b) / bandwidth;
            result += weight_a * weight_b * (-0.5 * normalized * normalized).exp();
        }
    }
    result
}

fn same_histogram_geometry(a: &Histogram, b: &Histogram) -> bool {
    a.counts.len() == b.counts.len() && nearly_equal(a.low, b.low) && nearly_equal(a.high, b.high)
}

fn nearly_equal(a: f64, b: f64) -> bool {
    (a - b).abs() <= 8.0 * f64::EPSILON * a.abs().max(b.abs()).max(1.0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SliceSummary {
    pub count: u64,
    pub dimensions: Vec<Moments>,
    pub histograms: Vec<Histogram>,
    pub norms: Moments,
    pub norm_histogram: Histogram,
    pub projection: Vec<Moments>,
    pub projection_histograms: Vec<Histogram>,
}

impl SliceSummary {
    fn new(dimension: usize, bins: usize, projections: usize, range: f64) -> Self {
        Self {
            count: 0,
            dimensions: vec![Moments::default(); dimension],
            histograms: (0..dimension)
                .map(|_| Histogram::new(-range, range, bins))
                .collect(),
            norms: Moments::default(),
            norm_histogram: Histogram::new(0.0, range * (dimension as f64).sqrt(), bins),
            projection: vec![Moments::default(); projections],
            projection_histograms: (0..projections)
                .map(|_| Histogram::new(-range, range, bins))
                .collect(),
        }
    }

    fn add(&mut self, vector: &[f64], norm: f64, projected_values: &[f64]) {
        add_values(
            vector,
            norm,
            projected_values,
            &mut self.count,
            &mut self.dimensions,
            &mut self.histograms,
            &mut self.norms,
            &mut self.norm_histogram,
            &mut self.projection,
            &mut self.projection_histograms,
        );
    }

    fn retained_bytes(&self) -> usize {
        retained_stats_bytes(
            &self.dimensions,
            &self.histograms,
            &self.norm_histogram,
            &self.projection,
            &self.projection_histograms,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub schema_version: u32,
    pub dimension: usize,
    pub count: u64,
    pub dimensions: Vec<Moments>,
    pub histograms: Vec<Histogram>,
    pub norms: Moments,
    pub norm_histogram: Histogram,
    pub projection: Vec<Moments>,
    pub projection_histograms: Vec<Histogram>,
    pub projection_seed: u64,
    pub projection_count: usize,
    pub max_slices: usize,
    pub slices: BTreeMap<String, SliceSummary>,
}

impl Summary {
    pub fn new(dimension: usize, bins: usize) -> Result<Self, String> {
        Self::with_sketch(dimension, bins, 0, 0x304)
    }

    pub fn with_sketch(
        dimension: usize,
        bins: usize,
        projection_count: usize,
        seed: u64,
    ) -> Result<Self, String> {
        Self::with_limits(dimension, bins, projection_count, seed, DEFAULT_MAX_SLICES)
    }

    pub fn with_limits(
        dimension: usize,
        bins: usize,
        projection_count: usize,
        seed: u64,
        max_slices: usize,
    ) -> Result<Self, String> {
        validate_configuration(dimension, bins, projection_count, max_slices)?;
        let range = coordinate_range(dimension);
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            dimension,
            count: 0,
            dimensions: vec![Moments::default(); dimension],
            histograms: (0..dimension)
                .map(|_| Histogram::new(-range, range, bins))
                .collect(),
            norms: Moments::default(),
            norm_histogram: Histogram::new(0.0, range * (dimension as f64).sqrt(), bins),
            projection: vec![Moments::default(); projection_count],
            projection_histograms: (0..projection_count)
                .map(|_| Histogram::new(-range, range, bins))
                .collect(),
            projection_seed: seed,
            projection_count,
            max_slices,
            slices: BTreeMap::new(),
        })
    }

    // Counts the fixed sketch payload and bounded label bytes, independent of
    // the number of rows ingested. Allocator and tree-node headers are estimates.
    pub fn retained_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            + retained_stats_bytes(
                &self.dimensions,
                &self.histograms,
                &self.norm_histogram,
                &self.projection,
                &self.projection_histograms,
            );
        for (label, slice) in &self.slices {
            bytes += label.capacity()
                + std::mem::size_of::<String>()
                + std::mem::size_of::<SliceSummary>()
                + slice.retained_bytes();
        }
        bytes
    }

    pub fn quantile(&self, dimension: usize, q: f64) -> Option<f64> {
        self.histograms.get(dimension)?.quantile(q)
    }

    pub fn norm_quantile(&self, q: f64) -> Option<f64> {
        self.norm_histogram.quantile(q)
    }

    pub fn add(&mut self, vector: &[f64], max_samples: u64) -> Result<(), String> {
        self.add_labeled(vector, max_samples, None)
    }

    pub fn add_labeled(
        &mut self,
        vector: &[f64],
        max_samples: u64,
        label: Option<&str>,
    ) -> Result<(), String> {
        if vector.len() != self.dimension {
            return Err(format!(
                "expected dimension {}, got {}",
                self.dimension,
                vector.len()
            ));
        }
        if vector.iter().any(|value| !value.is_finite()) {
            return Err("embedding values must be finite".into());
        }
        if self.count >= max_samples {
            return Err(format!("sample limit {max_samples} exceeded"));
        }
        if let Some(label) = label {
            validate_label(label)?;
            if !self.slices.contains_key(label) && self.slices.len() >= self.max_slices {
                return Err(format!("slice limit {} exceeded", self.max_slices));
            }
        }
        let norm = vector
            .iter()
            .fold(0.0f64, |accumulator, value| accumulator.hypot(*value));
        if !norm.is_finite() {
            return Err("embedding norm exceeds the supported numeric range".into());
        }
        let projected_values = (0..self.projection_count)
            .map(|row| projection_value(vector, self.projection_seed, row))
            .collect::<Vec<_>>();
        if projected_values.iter().any(|value| !value.is_finite()) {
            return Err("random projection exceeds the supported numeric range".into());
        }
        if !moments_can_add(&self.dimensions, vector)
            || !self.norms.can_add(norm)
            || !moments_can_add(&self.projection, &projected_values)
        {
            return Err("embedding values exceed the supported moment range".into());
        }
        if let Some(slice) = label.and_then(|label| self.slices.get(label)) {
            if !moments_can_add(&slice.dimensions, vector)
                || !slice.norms.can_add(norm)
                || !moments_can_add(&slice.projection, &projected_values)
            {
                return Err("embedding values exceed the supported slice moment range".into());
            }
        }
        add_values(
            vector,
            norm,
            &projected_values,
            &mut self.count,
            &mut self.dimensions,
            &mut self.histograms,
            &mut self.norms,
            &mut self.norm_histogram,
            &mut self.projection,
            &mut self.projection_histograms,
        );
        if let Some(label) = label {
            let slice = self.slices.entry(label.to_owned()).or_insert_with(|| {
                SliceSummary::new(
                    self.dimension,
                    self.histograms[0].counts.len(),
                    self.projection_count,
                    coordinate_range(self.dimension),
                )
            });
            slice.add(vector, norm, &projected_values);
        }
        Ok(())
    }
}

fn coordinate_range(_dimension: usize) -> f64 {
    10.0
}

#[allow(clippy::too_many_arguments)]
fn add_values(
    vector: &[f64],
    norm: f64,
    projected_values: &[f64],
    count: &mut u64,
    dimensions: &mut [Moments],
    histograms: &mut [Histogram],
    norms: &mut Moments,
    norm_histogram: &mut Histogram,
    projections: &mut [Moments],
    projection_histograms: &mut [Histogram],
) {
    for (index, value) in vector.iter().enumerate() {
        dimensions[index].add(*value);
        histograms[index].add(*value);
    }
    norms.add(norm);
    norm_histogram.add(norm);
    for ((moments, histogram), value) in projections
        .iter_mut()
        .zip(projection_histograms)
        .zip(projected_values)
    {
        moments.add(*value);
        histogram.add(*value);
    }
    *count += 1;
}

fn moments_can_add(moments: &[Moments], values: &[f64]) -> bool {
    moments.len() == values.len()
        && moments
            .iter()
            .zip(values)
            .all(|(moment, value)| moment.can_add(*value))
}

fn projection_value(vector: &[f64], seed: u64, row: usize) -> f64 {
    let mut sum = 0.0;
    for (column, value) in vector.iter().enumerate() {
        if projection_sign(seed, row, column) > 0 {
            sum += value;
        } else {
            sum -= value;
        }
    }
    sum / (vector.len() as f64).sqrt()
}

fn retained_stats_bytes(
    dimensions: &[Moments],
    histograms: &[Histogram],
    norm_histogram: &Histogram,
    projection: &[Moments],
    projection_histograms: &[Histogram],
) -> usize {
    std::mem::size_of_val(dimensions)
        + histograms
            .iter()
            .map(|histogram| {
                histogram.counts.capacity() * std::mem::size_of::<u64>()
                    + std::mem::size_of::<Histogram>()
            })
            .sum::<usize>()
        + std::mem::size_of::<Moments>()
        + norm_histogram.counts.capacity() * std::mem::size_of::<u64>()
        + std::mem::size_of::<Histogram>()
        + std::mem::size_of_val(projection)
        + projection_histograms
            .iter()
            .map(|histogram| {
                histogram.counts.capacity() * std::mem::size_of::<u64>()
                    + std::mem::size_of::<Histogram>()
            })
            .sum::<usize>()
}

fn projection_sign(seed: u64, row: usize, column: usize) -> i8 {
    let mut value = seed
        ^ (row as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ (column as u64).wrapping_mul(0xbf58476d1ce4e5b9);
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58476d1ce4e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d049bb133111eb);
    value ^= value >> 31;
    if value & 1 == 0 {
        1
    } else {
        -1
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub min_samples: u64,
    pub standardized_shift: f64,
    pub histogram_cdf: f64,
    pub variance_ratio: f64,
    pub projection_shift: f64,
    pub centroid_cosine_shift: f64,
    pub psi: f64,
    pub wasserstein: f64,
    pub sliced_mmd: f64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            min_samples: 30,
            standardized_shift: 3.0,
            histogram_cdf: 0.2,
            variance_ratio: 2.0,
            projection_shift: 3.0,
            centroid_cosine_shift: 0.1,
            psi: 0.2,
            wasserstein: 0.5,
            sliced_mmd: 0.2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimensionSignal {
    pub dimension: usize,
    pub standardized_mean_shift: f64,
    pub variance_ratio: f64,
    pub histogram_cdf: f64,
    pub psi: f64,
    pub wasserstein: f64,
    pub alerted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub status: String,
    pub severity: String,
    pub explanation: String,
    pub reference_count: u64,
    pub current_count: u64,
    pub centroid_cosine_shift: f64,
    pub max_standardized_shift: f64,
    pub max_variance_ratio: f64,
    pub max_histogram_cdf: f64,
    pub max_psi: f64,
    pub max_wasserstein: f64,
    pub max_projection_shift: f64,
    pub max_sliced_mmd: f64,
    pub norm_standardized_shift: f64,
    pub norm_variance_ratio: f64,
    pub norm_psi: f64,
    pub norm_wasserstein: f64,
    pub projection_psi: f64,
    pub projection_wasserstein: f64,
    pub norm_alerted: bool,
    pub projection_alerted: bool,
    pub affected_dimensions: Vec<usize>,
    pub dimensions: Vec<DimensionSignal>,
}

pub fn compare(reference: &Summary, current: &Summary, policy: &Policy) -> Result<Report, String> {
    compare_summaries(reference, current, policy)
}

pub fn compare_slice(
    reference: &Summary,
    current: &Summary,
    policy: &Policy,
    label: &str,
) -> Result<Report, String> {
    validate_label(label)?;
    validate_summary(reference)?;
    validate_summary(current)?;
    let reference_slice = reference
        .slices
        .get(label)
        .ok_or_else(|| format!("reference summary has no slice {label:?}"))?;
    let current_slice = current
        .slices
        .get(label)
        .ok_or_else(|| format!("current summary has no slice {label:?}"))?;
    let reference = summary_from_slice(reference, reference_slice);
    let current = summary_from_slice(current, current_slice);
    compare_summaries(&reference, &current, policy)
}

fn summary_from_slice(parent: &Summary, slice: &SliceSummary) -> Summary {
    Summary {
        schema_version: parent.schema_version,
        dimension: parent.dimension,
        count: slice.count,
        dimensions: slice.dimensions.clone(),
        histograms: slice.histograms.clone(),
        norms: slice.norms.clone(),
        norm_histogram: slice.norm_histogram.clone(),
        projection: slice.projection.clone(),
        projection_histograms: slice.projection_histograms.clone(),
        projection_seed: parent.projection_seed,
        projection_count: parent.projection_count,
        max_slices: 0,
        slices: BTreeMap::new(),
    }
}

fn compare_summaries(
    reference: &Summary,
    current: &Summary,
    policy: &Policy,
) -> Result<Report, String> {
    validate_summary(reference)?;
    validate_summary(current)?;
    if reference.dimension != current.dimension
        || reference.histograms.len() != current.histograms.len()
    {
        return Err("incompatible summary dimensions".into());
    }
    if reference.projection_count != current.projection_count
        || reference.projection_seed != current.projection_seed
    {
        return Err("incompatible projection configuration".into());
    }
    if !compatible_histograms(reference, current) {
        return Err("incompatible histogram binning or ranges".into());
    }
    validate_policy(policy)?;

    let enough = reference.count >= policy.min_samples && current.count >= policy.min_samples;
    let mut max_shift = 0.0f64;
    let mut max_variance_ratio = 1.0f64;
    let mut max_cdf = 0.0f64;
    let mut max_psi = 0.0f64;
    let mut max_wasserstein = 0.0f64;
    let mut dimensions = Vec::with_capacity(reference.dimension);
    for index in 0..reference.dimension {
        let baseline = &reference.dimensions[index];
        let observed = &current.dimensions[index];
        let shift = standardized_shift(baseline, observed);
        let variance_ratio = symmetric_ratio(baseline.variance(), observed.variance());
        let cdf = reference.histograms[index].cdf_distance(&current.histograms[index]);
        let psi = reference.histograms[index].psi(&current.histograms[index]);
        let wasserstein = reference.histograms[index].wasserstein(&current.histograms[index]);
        let alerted = enough
            && (shift >= policy.standardized_shift
                || variance_ratio >= policy.variance_ratio
                || cdf >= policy.histogram_cdf
                || psi >= policy.psi
                || wasserstein >= policy.wasserstein);
        max_shift = max_shift.max(shift);
        max_variance_ratio = max_variance_ratio.max(variance_ratio);
        max_cdf = max_cdf.max(cdf);
        max_psi = max_psi.max(psi);
        max_wasserstein = max_wasserstein.max(wasserstein);
        dimensions.push(DimensionSignal {
            dimension: index,
            standardized_mean_shift: shift,
            variance_ratio,
            histogram_cdf: cdf,
            psi,
            wasserstein,
            alerted,
        });
    }

    let centroid_shift = cosine_centroid_shift(reference, current);
    let norm_shift = standardized_shift(&reference.norms, &current.norms);
    let norm_variance_ratio = symmetric_ratio(reference.norms.variance(), current.norms.variance());
    let norm_psi = reference.norm_histogram.psi(&current.norm_histogram);
    let norm_wasserstein = reference
        .norm_histogram
        .wasserstein(&current.norm_histogram);
    let mut max_projection_shift = 0.0f64;
    let mut projection_psi = 0.0f64;
    let mut projection_wasserstein = 0.0f64;
    let mut max_sliced_mmd = 0.0f64;
    for index in 0..reference.projection_count {
        max_projection_shift = max_projection_shift.max(standardized_shift(
            &reference.projection[index],
            &current.projection[index],
        ));
        projection_psi = projection_psi
            .max(reference.projection_histograms[index].psi(&current.projection_histograms[index]));
        projection_wasserstein = projection_wasserstein.max(
            reference.projection_histograms[index]
                .wasserstein(&current.projection_histograms[index]),
        );
        max_sliced_mmd = max_sliced_mmd
            .max(reference.projection_histograms[index].mmd(&current.projection_histograms[index]));
    }
    max_psi = max_psi.max(norm_psi).max(projection_psi);
    max_wasserstein = max_wasserstein
        .max(norm_wasserstein)
        .max(projection_wasserstein);

    let dimension_alerted = dimensions.iter().any(|signal| signal.alerted);
    let norm_alerted = enough
        && (norm_shift >= policy.standardized_shift
            || norm_variance_ratio >= policy.variance_ratio
            || norm_psi >= policy.psi
            || norm_wasserstein >= policy.wasserstein);
    let projection_alerted = enough
        && (max_projection_shift >= policy.projection_shift
            || projection_psi >= policy.psi
            || projection_wasserstein >= policy.wasserstein
            || max_sliced_mmd >= policy.sliced_mmd);
    let centroid_alerted = enough && centroid_shift >= policy.centroid_cosine_shift;
    let alert_groups = usize::from(dimension_alerted)
        + usize::from(norm_alerted)
        + usize::from(projection_alerted)
        + usize::from(centroid_alerted);
    let severity = if !enough {
        "insufficient_evidence"
    } else {
        match alert_groups {
            0 => "stable",
            1 => "moderate",
            2 => "high",
            _ => "critical",
        }
    };
    let status = if !enough {
        "insufficient_evidence"
    } else if alert_groups > 0 {
        "drift_detected"
    } else {
        "stable"
    };
    let affected_dimensions = dimensions
        .iter()
        .filter(|signal| signal.alerted)
        .map(|signal| signal.dimension)
        .collect();

    Ok(Report {
        schema_version: SCHEMA_VERSION,
        status: status.into(),
        severity: severity.into(),
        explanation: if !enough {
            format!(
                "need at least {} samples in each summary",
                policy.min_samples
            )
        } else if alert_groups > 0 {
            format!("{alert_groups} drift signal groups exceeded configured thresholds")
        } else {
            "all configured drift metrics are within thresholds".into()
        },
        reference_count: reference.count,
        current_count: current.count,
        centroid_cosine_shift: centroid_shift,
        max_standardized_shift: max_shift,
        max_variance_ratio,
        max_histogram_cdf: max_cdf,
        max_psi,
        max_wasserstein,
        max_projection_shift,
        max_sliced_mmd,
        norm_standardized_shift: norm_shift,
        norm_variance_ratio,
        norm_psi,
        norm_wasserstein,
        projection_psi,
        projection_wasserstein,
        norm_alerted,
        projection_alerted,
        affected_dimensions,
        dimensions,
    })
}

fn standardized_shift(reference: &Moments, current: &Moments) -> f64 {
    let difference = (current.mean - reference.mean).abs();
    if !difference.is_finite() {
        return f64::MAX;
    }
    let shift = difference / reference.variance().sqrt().max(1e-12);
    if shift.is_finite() {
        shift
    } else {
        f64::MAX
    }
}

fn symmetric_ratio(a: f64, b: f64) -> f64 {
    if a.max(b) <= 1e-24 {
        1.0
    } else {
        let ratio = (b.max(1e-24) / a.max(1e-24)).max(a.max(1e-24) / b.max(1e-24));
        if ratio.is_finite() {
            ratio
        } else {
            f64::MAX
        }
    }
}

fn cosine_centroid_shift(reference: &Summary, current: &Summary) -> f64 {
    let scale_a = reference
        .dimensions
        .iter()
        .map(|moment| moment.mean.abs())
        .fold(0.0, f64::max);
    let scale_b = current
        .dimensions
        .iter()
        .map(|moment| moment.mean.abs())
        .fold(0.0, f64::max);
    if scale_a <= f64::EPSILON && scale_b <= f64::EPSILON {
        0.0
    } else if scale_a <= f64::EPSILON || scale_b <= f64::EPSILON {
        1.0
    } else {
        let (mut dot, mut squared_norm_a, mut squared_norm_b) = (0.0, 0.0, 0.0);
        for (moment_a, moment_b) in reference.dimensions.iter().zip(&current.dimensions) {
            let value_a = moment_a.mean / scale_a;
            let value_b = moment_b.mean / scale_b;
            dot += value_a * value_b;
            squared_norm_a += value_a * value_a;
            squared_norm_b += value_b * value_b;
        }
        let norm_a = squared_norm_a.sqrt();
        let norm_b = squared_norm_b.sqrt();
        (1.0 - (dot / (norm_a * norm_b)).clamp(-1.0, 1.0)).clamp(0.0, 2.0)
    }
}

fn compatible_histograms(reference: &Summary, current: &Summary) -> bool {
    reference
        .histograms
        .iter()
        .zip(&current.histograms)
        .all(|(a, b)| same_histogram_geometry(a, b))
        && same_histogram_geometry(&reference.norm_histogram, &current.norm_histogram)
        && reference
            .projection_histograms
            .iter()
            .zip(&current.projection_histograms)
            .all(|(a, b)| same_histogram_geometry(a, b))
}

fn validate_policy(policy: &Policy) -> Result<(), String> {
    if policy.min_samples == 0
        || [
            policy.standardized_shift,
            policy.histogram_cdf,
            policy.variance_ratio,
            policy.projection_shift,
            policy.centroid_cosine_shift,
            policy.psi,
            policy.wasserstein,
            policy.sliced_mmd,
        ]
        .iter()
        .any(|threshold| !threshold.is_finite() || *threshold <= 0.0)
    {
        return Err("thresholds and minimum samples must be positive and finite".into());
    }
    Ok(())
}

pub fn validate_summary(summary: &Summary) -> Result<(), String> {
    if summary.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "unsupported summary schema version {}",
            summary.schema_version
        ));
    }
    let bins = summary
        .histograms
        .first()
        .map_or(0, |histogram| histogram.counts.len());
    validate_configuration(
        summary.dimension,
        bins,
        summary.projection_count,
        summary.max_slices,
    )?;
    if summary.dimensions.len() != summary.dimension
        || summary.histograms.len() != summary.dimension
        || summary.projection.len() != summary.projection_count
        || summary.projection_histograms.len() != summary.projection_count
        || summary.slices.len() > summary.max_slices
    {
        return Err("invalid summary shape".into());
    }
    validate_stats(
        summary.count,
        &summary.dimensions,
        &summary.histograms,
        &summary.norms,
        &summary.norm_histogram,
        &summary.projection,
        &summary.projection_histograms,
        summary.dimension,
        bins,
    )?;
    for (label, slice) in &summary.slices {
        validate_label(label)?;
        if slice.count == 0
            || slice.count > summary.count
            || slice.dimensions.len() != summary.dimension
            || slice.projection.len() != summary.projection_count
            || slice.projection_histograms.len() != summary.projection_count
        {
            return Err("empty slice summary".into());
        }
        validate_stats(
            slice.count,
            &slice.dimensions,
            &slice.histograms,
            &slice.norms,
            &slice.norm_histogram,
            &slice.projection,
            &slice.projection_histograms,
            summary.dimension,
            bins,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_stats(
    count: u64,
    dimensions: &[Moments],
    histograms: &[Histogram],
    norms: &Moments,
    norm_histogram: &Histogram,
    projection: &[Moments],
    projection_histograms: &[Histogram],
    dimension: usize,
    bins: usize,
) -> Result<(), String> {
    if dimensions.len() != dimension
        || histograms.len() != dimension
        || projection.len() != projection_histograms.len()
        || dimensions
            .iter()
            .chain(projection)
            .chain(std::iter::once(norms))
            .any(|moments| {
                moments.count != count
                    || !moments.mean.is_finite()
                    || !moments.m2.is_finite()
                    || moments.m2 < -1e-12
            })
    {
        return Err("invalid moment summary".into());
    }
    if histograms
        .iter()
        .chain(std::iter::once(norm_histogram))
        .chain(projection_histograms)
        .any(|histogram| {
            histogram.counts.len() != bins
                || !histogram.low.is_finite()
                || !histogram.high.is_finite()
                || histogram.low >= histogram.high
                || !(histogram.high - histogram.low).is_finite()
                || histogram.total() != count
        })
    {
        return Err("invalid histogram summary".into());
    }
    if histograms
        .iter()
        .chain(projection_histograms)
        .any(|histogram| !same_histogram_geometry(&histograms[0], histogram))
    {
        return Err("inconsistent coordinate or projection histogram configuration".into());
    }
    Ok(())
}

fn validate_configuration(
    dimension: usize,
    bins: usize,
    projections: usize,
    slices: usize,
) -> Result<(), String> {
    let coordinate_cells = dimension
        .checked_mul(bins)
        .ok_or_else(|| "histogram configuration exceeds supported limits".to_owned())?;
    let projection_cells = projections
        .checked_mul(bins)
        .ok_or_else(|| "histogram configuration exceeds supported limits".to_owned())?;
    let per_summary_cells = coordinate_cells
        .checked_add(projection_cells)
        .and_then(|cells| cells.checked_add(bins))
        .ok_or_else(|| "histogram configuration exceeds supported limits".to_owned())?;
    let total_cells = per_summary_cells
        .checked_mul(slices.saturating_add(1))
        .ok_or_else(|| "histogram configuration exceeds supported limits".to_owned())?;
    let histogram_count = dimension
        .checked_add(projections)
        .and_then(|count| count.checked_add(1))
        .and_then(|count| count.checked_mul(slices.saturating_add(1)))
        .ok_or_else(|| "histogram configuration exceeds supported limits".to_owned())?;
    if dimension == 0
        || dimension > MAX_DIMENSION
        || !(2..=MAX_BINS).contains(&bins)
        || coordinate_cells > MAX_HISTOGRAM_CELLS
        || projections > MAX_PROJECTIONS
        || slices > MAX_SLICES
        || total_cells > MAX_TOTAL_HISTOGRAM_CELLS
        || histogram_count > MAX_TOTAL_HISTOGRAMS
    {
        return Err(
            "dimension, histogram, projection, or slice limit exceeds supported bounds".into(),
        );
    }
    Ok(())
}

fn validate_label(label: &str) -> Result<(), String> {
    if label.is_empty() || label.len() > MAX_LABEL_BYTES || label.chars().any(char::is_control) {
        return Err(format!(
            "slice labels must contain 1 to {MAX_LABEL_BYTES} printable bytes"
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingValuePolicy {
    Reject,
    DropRow,
    Zero,
}

#[derive(Debug, Clone)]
pub struct IngestOptions {
    pub max_samples: u64,
    pub max_line_bytes: usize,
    pub max_slices: usize,
    pub slice_field: Option<String>,
    pub missing_policy: MissingValuePolicy,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self {
            max_samples: 1_000_000,
            max_line_bytes: MAX_LINE_BYTES,
            max_slices: DEFAULT_MAX_SLICES,
            slice_field: None,
            missing_policy: MissingValuePolicy::Reject,
        }
    }
}

pub fn ingest<R: BufRead>(
    reader: R,
    summary: &mut Summary,
    max_samples: u64,
    max_line_bytes: usize,
) -> Result<u64, String> {
    ingest_with_options(
        reader,
        summary,
        &IngestOptions {
            max_samples,
            max_line_bytes,
            max_slices: summary.max_slices,
            ..IngestOptions::default()
        },
    )
}

pub fn ingest_with_options<R: BufRead>(
    reader: R,
    summary: &mut Summary,
    options: &IngestOptions,
) -> Result<u64, String> {
    validate_summary(summary)?;
    if options.max_samples == 0 || options.max_line_bytes == 0 {
        return Err("sample and line limits must be positive".into());
    }
    if options.max_slices > summary.max_slices {
        return Err("ingest slice limit exceeds summary slice capacity".into());
    }
    let max_line_bytes = options.max_line_bytes.min(MAX_LINE_BYTES);
    let mut accepted = 0u64;
    let mut reader = reader;
    let mut line_number = 0usize;
    while let Some(line) = read_bounded_line(&mut reader, max_line_bytes)
        .map_err(|error| format!("line {}: {error}", line_number + 1))?
    {
        line_number += 1;
        let line =
            String::from_utf8(line).map_err(|error| format!("line {line_number}: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_str(&line).map_err(|error| format!("line {line_number}: {error}"))?;
        let vector_value = value
            .get("embedding")
            .unwrap_or(&value)
            .as_array()
            .ok_or_else(|| format!("line {line_number}: expected numeric vector"))?;
        let mut vector = Vec::with_capacity(vector_value.len());
        let mut missing = false;
        for item in vector_value {
            if item.is_null() {
                missing = true;
                vector.push(0.0);
            } else if let Some(number) = item.as_f64() {
                if !number.is_finite() {
                    return Err(format!("line {line_number}: vector values must be finite"));
                }
                vector.push(number);
            } else {
                return Err(format!(
                    "line {line_number}: expected finite numeric vector"
                ));
            }
        }
        if vector.len() != summary.dimension {
            return Err(format!(
                "line {line_number}: expected dimension {}, got {}",
                summary.dimension,
                vector.len()
            ));
        }
        if missing {
            match options.missing_policy {
                MissingValuePolicy::Reject => {
                    return Err(format!("line {line_number}: missing embedding value"));
                }
                MissingValuePolicy::DropRow => continue,
                MissingValuePolicy::Zero => {}
            }
        }
        let label = select_label(&value, options.slice_field.as_deref(), line_number)?;
        let label = if options.max_slices == 0 { None } else { label };
        if label.as_ref().is_some_and(|label| {
            !summary.slices.contains_key(label) && summary.slices.len() >= options.max_slices
        }) {
            return Err(format!(
                "line {line_number}: ingest slice limit {} exceeded",
                options.max_slices
            ));
        }
        summary
            .add_labeled(&vector, options.max_samples, label.as_deref())
            .map_err(|error| format!("line {line_number}: {error}"))?;
        accepted += 1;
    }
    Ok(accepted)
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, String> {
    let mut line = Vec::with_capacity(max_bytes.min(8_192));
    loop {
        let buffer = reader.fill_buf().map_err(|error| error.to_string())?;
        if buffer.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Ok(Some(line))
            };
        }
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let content_len = newline.unwrap_or(buffer.len());
        if line.len().saturating_add(content_len) > max_bytes {
            return Err("input line exceeds byte limit".into());
        }
        line.extend_from_slice(&buffer[..content_len]);
        let consumed = content_len + usize::from(newline.is_some());
        reader.consume(consumed);
        if newline.is_some() {
            return Ok(Some(line));
        }
    }
}

fn select_label(
    value: &serde_json::Value,
    configured_field: Option<&str>,
    line_number: usize,
) -> Result<Option<String>, String> {
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    let label = if let Some(field) = configured_field {
        object.get(field)
    } else {
        object.get("tenant").or_else(|| object.get("slice"))
    };
    let Some(label) = label else {
        return Ok(None);
    };
    let label = label
        .as_str()
        .ok_or_else(|| format!("line {line_number}: slice label must be a string"))?;
    validate_label(label).map_err(|error| format!("line {line_number}: {error}"))?;
    Ok(Some(label.to_owned()))
}

pub fn write_json<W: Write, T: Serialize>(mut output: W, value: &T) -> Result<(), String> {
    serde_json::to_writer(&mut output, value).map_err(|error| error.to_string())?;
    output.write_all(b"\n").map_err(|error| error.to_string())
}
