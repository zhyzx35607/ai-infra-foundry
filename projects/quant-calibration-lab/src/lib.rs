//! Streaming activation calibration and deterministic quantization planning.
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    InvalidConfig(&'static str),
    ShapeMismatch,
    InvalidBits(u8),
    NoFiniteSamples,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeMethod {
    MinMax,
    Percentile,
    Histogram,
}

/// Integer quantizer mapping. Symmetric plans use a zero-centered range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Symmetric,
    Asymmetric,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Granularity {
    Tensor,
    Channel,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NonFinitePolicy {
    Ignore,
    Reject,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub channels: usize,
    pub sample_capacity: usize,
    pub histogram_bins: usize,
    pub percentile: f64,
    pub seed: u64,
    pub non_finite: NonFinitePolicy,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            channels: 1,
            sample_capacity: 4096,
            histogram_bins: 2048,
            percentile: 99.9,
            seed: 1,
            non_finite: NonFinitePolicy::Ignore,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuantizationPlan {
    pub bits: u8,
    pub signed: bool,
    pub scales: Vec<f64>,
    pub zero_points: Vec<i64>,
    pub low: Vec<f64>,
    pub high: Vec<f64>,
    pub saturation_fraction: Vec<f64>,
    pub mean_absolute_error: Vec<f64>,
    pub mean_squared_error: Vec<f64>,
    pub max_absolute_error: Vec<f64>,
    pub finite_values: Vec<u64>,
    pub metric_sample_values: Vec<u64>,
    pub ignored_non_finite: u64,
}

#[derive(Debug, Clone)]
struct Stats {
    min: f64,
    max: f64,
    count: u64,
    ignored: u64,
    sample: Vec<f64>,
    seen: u64,
    bins: Vec<u64>,
}
impl Stats {
    fn new(cfg: &Config) -> Self {
        Self {
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            count: 0,
            ignored: 0,
            sample: Vec::with_capacity(cfg.sample_capacity),
            seen: 0,
            bins: vec![0; cfg.histogram_bins],
        }
    }
}

pub struct Calibrator {
    cfg: Config,
    stats: Vec<Stats>,
    rng: u64,
    next_channel: usize,
}
impl Calibrator {
    pub fn new(cfg: Config) -> Result<Self, Error> {
        if cfg.channels == 0 {
            return Err(Error::InvalidConfig("channels must be positive"));
        }
        if cfg.sample_capacity == 0 {
            return Err(Error::InvalidConfig("sample capacity must be positive"));
        }
        if cfg.channels > 4096 || cfg.sample_capacity > 10_000_000 {
            return Err(Error::InvalidConfig(
                "channels or sample capacity exceed supported limits",
            ));
        }
        if cfg.histogram_bins < 2 {
            return Err(Error::InvalidConfig("histogram requires at least two bins"));
        }
        if cfg.histogram_bins > 1_000_000 {
            return Err(Error::InvalidConfig(
                "histogram exceeds supported bin limit",
            ));
        }
        if !(0.0 < cfg.percentile && cfg.percentile <= 100.0) {
            return Err(Error::InvalidConfig("percentile must be in (0, 100]"));
        }
        let stats = (0..cfg.channels).map(|_| Stats::new(&cfg)).collect();
        let rng = cfg.seed.max(1);
        Ok(Self {
            cfg,
            stats,
            rng,
            next_channel: 0,
        })
    }
    fn random(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }
    /// Stream values in channel-interleaved order; `channel` is selected by index modulo configured channels.
    pub fn update(&mut self, values: &[f32]) -> Result<(), Error> {
        if self.cfg.non_finite == NonFinitePolicy::Reject && values.iter().any(|x| !x.is_finite()) {
            return Err(Error::InvalidConfig("non-finite activation encountered"));
        }
        for &x in values {
            let ch = self.next_channel;
            self.next_channel = (self.next_channel + 1) % self.cfg.channels;
            if !x.is_finite() {
                if self.cfg.non_finite == NonFinitePolicy::Reject {
                    return Err(Error::InvalidConfig("non-finite activation encountered"));
                }
                self.stats[ch].ignored += 1;
                continue;
            }
            let v = x as f64;
            let j = self.random();
            let s = &mut self.stats[ch];
            update_histogram(s, v, self.cfg.histogram_bins);
            s.min = s.min.min(v);
            s.max = s.max.max(v);
            s.count += 1;
            s.seen += 1;
            // Reservoir sampling has a strict per-channel capacity and is reproducible for a fixed stream and seed.
            if s.sample.len() < self.cfg.sample_capacity {
                s.sample.push(v);
            } else {
                let slot = j % s.seen;
                if slot < self.cfg.sample_capacity as u64 {
                    s.sample[slot as usize] = v;
                }
            }
        }
        Ok(())
    }
    pub fn retained_sample_values(&self) -> usize {
        self.stats.iter().map(|s| s.sample.len()).sum()
    }
    pub fn sample_memory_bytes(&self) -> usize {
        self.retained_sample_values() * std::mem::size_of::<f64>()
    }
    pub fn histogram_memory_bytes(&self) -> usize {
        self.stats
            .iter()
            .map(|stats| stats.bins.len() * std::mem::size_of::<u64>())
            .sum()
    }
    pub fn calibration_memory_bytes(&self) -> usize {
        self.sample_memory_bytes() + self.histogram_memory_bytes()
    }
    pub fn plan(
        &self,
        method: RangeMethod,
        bits: u8,
        signed: bool,
        granularity: Granularity,
    ) -> Result<QuantizationPlan, Error> {
        self.plan_scheme(method, bits, signed, granularity, Scheme::Asymmetric)
    }

    pub fn plan_scheme(
        &self,
        method: RangeMethod,
        bits: u8,
        signed: bool,
        granularity: Granularity,
        scheme: Scheme,
    ) -> Result<QuantizationPlan, Error> {
        if !(2..=16).contains(&bits) {
            return Err(Error::InvalidBits(bits));
        }
        if self.stats.iter().all(|s| s.count == 0) {
            return Err(Error::NoFiniteSamples);
        }
        let qs: Vec<Vec<usize>> = match granularity {
            Granularity::Tensor => vec![(0..self.stats.len()).collect()],
            Granularity::Channel => (0..self.stats.len()).map(|i| vec![i]).collect(),
        };
        let mut lows = Vec::new();
        let mut highs = Vec::new();
        let mut scales = Vec::new();
        let mut zps = Vec::new();
        let mut sats = Vec::new();
        let mut maes = Vec::new();
        let mut mses = Vec::new();
        let mut maxes = Vec::new();
        let mut counts = Vec::new();
        let mut metric_counts = Vec::new();
        let mut ignored = 0;
        for group in qs {
            ignored += group.iter().map(|&i| self.stats[i].ignored).sum::<u64>();
            let active: Vec<&Stats> = group
                .iter()
                .map(|&i| &self.stats[i])
                .filter(|s| s.count > 0)
                .collect();
            if active.is_empty() {
                lows.push(0.0);
                highs.push(0.0);
                scales.push(1.0);
                zps.push(0);
                sats.push(0.0);
                maes.push(0.0);
                mses.push(0.0);
                maxes.push(0.0);
                counts.push(0);
                metric_counts.push(0);
                continue;
            }
            let mut vals = Vec::new();
            for s in &active {
                vals.extend_from_slice(&s.sample);
            }
            vals.sort_by(f64::total_cmp);
            let lo = active.iter().map(|s| s.min).fold(f64::INFINITY, f64::min);
            let hi = active
                .iter()
                .map(|s| s.max)
                .fold(f64::NEG_INFINITY, f64::max);
            let (mut low, mut high) = match method {
                RangeMethod::MinMax => (lo, hi),
                RangeMethod::Percentile => {
                    let tail = ((100.0 - self.cfg.percentile) / 200.0).max(0.0);
                    let a = ((tail * vals.len() as f64).floor() as usize).min(vals.len() - 1);
                    let b = (((1.0 - tail) * vals.len() as f64).ceil() as usize)
                        .saturating_sub(1)
                        .min(vals.len() - 1);
                    (vals[a], vals[b])
                }
                RangeMethod::Histogram => {
                    let bins = self.cfg.histogram_bins;
                    let width = (hi - lo).max(f64::EPSILON) / bins as f64;
                    let mut histogram = vec![0u64; bins];
                    for s in &active {
                        let channel_width = (s.max - s.min).max(f64::EPSILON) / bins as f64;
                        for (index, count) in s.bins.iter().enumerate() {
                            if *count == 0 {
                                continue;
                            }
                            let center = s.min + (index as f64 + 0.5) * channel_width;
                            let target = (((center - lo) / width).floor() as usize).min(bins - 1);
                            histogram[target] += count;
                        }
                    }
                    let histogram_total: u64 = histogram.iter().sum();
                    let tail = ((100.0 - self.cfg.percentile) / 200.0 * histogram_total as f64)
                        .floor() as u64;
                    let target = tail + 1;
                    let mut cumulative = 0u64;
                    let mut low_bin = 0;
                    for (index, count) in histogram.iter().enumerate() {
                        cumulative += count;
                        if cumulative >= target {
                            low_bin = index;
                            break;
                        }
                    }
                    cumulative = 0;
                    let mut high_bin = bins - 1;
                    for (index, count) in histogram.iter().enumerate().rev() {
                        cumulative += count;
                        if cumulative >= target {
                            high_bin = index;
                            break;
                        }
                    }
                    (
                        (lo + low_bin as f64 * width).max(lo),
                        (lo + (high_bin + 1) as f64 * width).min(hi),
                    )
                }
            };
            if scheme == Scheme::Symmetric {
                let magnitude = low.abs().max(high.abs());
                low = -magnitude;
                high = magnitude;
            }
            let (qmin, qmax) = if signed && scheme == Scheme::Symmetric {
                (-(1i64 << (bits - 1)) + 1, (1i64 << (bits - 1)) - 1)
            } else if signed {
                (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1)
            } else {
                (0, (1i64 << bits) - 1)
            };
            let (scale, zp) = if scheme == Scheme::Symmetric {
                let zp = if signed { 0 } else { (qmin + qmax + 1) / 2 };
                let code_radius = (zp - qmin).min(qmax - zp) as f64;
                (
                    high.abs().max(low.abs()).max(f64::EPSILON) / code_radius,
                    zp,
                )
            } else {
                let span = (high - low).max(f64::EPSILON);
                let scale = span / (qmax - qmin) as f64;
                let zp =
                    ((qmin as f64 - low / scale).round()).clamp(qmin as f64, qmax as f64) as i64;
                (scale, zp)
            };
            let mut sat = 0u64;
            let (mut err, mut squared_err, mut maxerr, mut n) = (0.0_f64, 0.0_f64, 0.0_f64, 0u64);
            for s in &active {
                for &v in &s.sample {
                    let raw = (v / scale + zp as f64).round();
                    if raw < qmin as f64 || raw > qmax as f64 {
                        sat += 1;
                    }
                    let recon = (raw.clamp(qmin as f64, qmax as f64) - zp as f64) * scale;
                    let e = (v - recon).abs();
                    err += e;
                    squared_err += e * e;
                    maxerr = maxerr.max(e);
                    n += 1;
                }
            }
            lows.push(low);
            highs.push(high);
            scales.push(scale);
            zps.push(zp);
            sats.push(if n == 0 { 0.0 } else { sat as f64 / n as f64 });
            maes.push(if n == 0 { 0.0 } else { err / n as f64 });
            mses.push(if n == 0 { 0.0 } else { squared_err / n as f64 });
            maxes.push(maxerr);
            counts.push(active.iter().map(|s| s.count).sum());
            metric_counts.push(n);
        }
        Ok(QuantizationPlan {
            bits,
            signed,
            scales,
            zero_points: zps,
            low: lows,
            high: highs,
            saturation_fraction: sats,
            mean_absolute_error: maes,
            mean_squared_error: mses,
            max_absolute_error: maxes,
            finite_values: counts,
            metric_sample_values: metric_counts,
            ignored_non_finite: ignored,
        })
    }
}

fn update_histogram(stats: &mut Stats, value: f64, bins: usize) {
    if stats.count == 0 {
        stats.min = value;
        stats.max = value;
        stats.bins[0] = 1;
        return;
    }
    let old_min = stats.min;
    let old_max = stats.max;
    let new_min = old_min.min(value);
    let new_max = old_max.max(value);
    if new_min != old_min || new_max != old_max {
        let old_width = (old_max - old_min).max(f64::EPSILON) / bins as f64;
        let mut rebinned = vec![0u64; bins];
        for (index, count) in stats.bins.iter().enumerate() {
            if *count == 0 {
                continue;
            }
            let center = old_min + (index as f64 + 0.5) * old_width;
            let target =
                (((center - new_min) / (new_max - new_min).max(f64::EPSILON) * bins as f64).floor()
                    as usize)
                    .min(bins - 1);
            rebinned[target] += count;
        }
        stats.bins = rebinned;
        stats.min = new_min;
        stats.max = new_max;
    }
    let width = (stats.max - stats.min).max(f64::EPSILON) / bins as f64;
    let index = (((value - stats.min) / width).floor() as usize).min(bins - 1);
    stats.bins[index] += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_sampling_and_outlier_tradeoff_are_deterministic() {
        let config = Config {
            sample_capacity: 64,
            histogram_bins: 128,
            percentile: 99.0,
            seed: 19,
            ..Config::default()
        };
        let values: Vec<f32> = (0..20_000)
            .map(|i| {
                if i == 19_999 {
                    100.0
                } else {
                    ((i % 97) as f32 - 48.0) / 16.0
                }
            })
            .collect();
        let mut first = Calibrator::new(config.clone()).unwrap();
        let mut second = Calibrator::new(config).unwrap();
        for chunk in values.chunks(113) {
            first.update(chunk).unwrap();
        }
        second.update(&values).unwrap();
        assert_eq!(first.retained_sample_values(), 64);
        assert!(first.sample_memory_bytes() <= 64 * std::mem::size_of::<f64>());
        let minmax = first
            .plan_scheme(
                RangeMethod::MinMax,
                8,
                true,
                Granularity::Tensor,
                Scheme::Symmetric,
            )
            .unwrap();
        let clipped = first
            .plan_scheme(
                RangeMethod::Percentile,
                8,
                true,
                Granularity::Tensor,
                Scheme::Symmetric,
            )
            .unwrap();
        assert!(clipped.high[0] < minmax.high[0]);
        assert!(clipped.saturation_fraction[0] >= minmax.saturation_fraction[0]);
        assert_eq!(
            first
                .plan_scheme(
                    RangeMethod::Histogram,
                    8,
                    true,
                    Granularity::Tensor,
                    Scheme::Asymmetric
                )
                .unwrap(),
            second
                .plan_scheme(
                    RangeMethod::Histogram,
                    8,
                    true,
                    Granularity::Tensor,
                    Scheme::Asymmetric
                )
                .unwrap()
        );
        assert!(minmax.mean_squared_error[0].is_finite());
    }

    #[test]
    fn symmetric_and_asymmetric_ranges_and_rejected_updates() {
        let mut calibrator = Calibrator::new(Config {
            non_finite: NonFinitePolicy::Reject,
            ..Config::default()
        })
        .unwrap();
        calibrator.update(&[1.0, 2.0, 3.0]).unwrap();
        let symmetric = calibrator
            .plan_scheme(
                RangeMethod::MinMax,
                8,
                true,
                Granularity::Tensor,
                Scheme::Symmetric,
            )
            .unwrap();
        let asymmetric = calibrator
            .plan_scheme(
                RangeMethod::MinMax,
                8,
                true,
                Granularity::Tensor,
                Scheme::Asymmetric,
            )
            .unwrap();
        assert_eq!(symmetric.zero_points, vec![0]);
        assert!(asymmetric.zero_points[0] < 0);
        let unsigned_symmetric = calibrator
            .plan_scheme(
                RangeMethod::MinMax,
                8,
                false,
                Granularity::Tensor,
                Scheme::Symmetric,
            )
            .unwrap();
        assert_eq!(unsigned_symmetric.zero_points[0], 128);
        assert_eq!(unsigned_symmetric.saturation_fraction[0], 0.0);
        assert!(calibrator.update(&[4.0, f32::NAN]).is_err());
        let after = calibrator
            .plan_scheme(
                RangeMethod::MinMax,
                8,
                true,
                Granularity::Tensor,
                Scheme::Asymmetric,
            )
            .unwrap();
        assert_eq!(asymmetric, after);
    }
}
