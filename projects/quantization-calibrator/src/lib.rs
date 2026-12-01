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
    pub max_absolute_error: Vec<f64>,
    pub finite_values: Vec<u64>,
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
}
impl Calibrator {
    pub fn new(cfg: Config) -> Result<Self, Error> {
        if cfg.channels == 0 {
            return Err(Error::InvalidConfig("channels must be positive"));
        }
        if cfg.sample_capacity == 0 {
            return Err(Error::InvalidConfig("sample capacity must be positive"));
        }
        if cfg.histogram_bins < 2 {
            return Err(Error::InvalidConfig("histogram requires at least two bins"));
        }
        if !(0.0 < cfg.percentile && cfg.percentile <= 100.0) {
            return Err(Error::InvalidConfig("percentile must be in (0, 100]"));
        }
        let stats = (0..cfg.channels).map(|_| Stats::new(&cfg)).collect();
        let rng = cfg.seed.max(1);
        Ok(Self { cfg, stats, rng })
    }
    fn random(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }
    /// Stream values in channel-interleaved order; `channel` is selected by index modulo configured channels.
    pub fn update(&mut self, values: &[f32]) -> Result<(), Error> {
        for (i, &x) in values.iter().enumerate() {
            let ch = i % self.cfg.channels;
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
        self.rebuild_histograms();
        Ok(())
    }
    fn rebuild_histograms(&mut self) {
        for s in &mut self.stats {
            s.bins.fill(0);
            if s.count == 0 || s.max == s.min {
                continue;
            }
            for &v in &s.sample {
                let b = (((v - s.min) / (s.max - s.min)) * self.cfg.histogram_bins as f64).floor()
                    as usize;
                s.bins[b.min(self.cfg.histogram_bins - 1)] += 1;
            }
        }
    }
    pub fn retained_sample_values(&self) -> usize {
        self.stats.iter().map(|s| s.sample.len()).sum()
    }
    pub fn sample_memory_bytes(&self) -> usize {
        self.retained_sample_values() * std::mem::size_of::<f64>()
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
        let mut maxes = Vec::new();
        let mut counts = Vec::new();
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
                maxes.push(0.0);
                counts.push(0);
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
                    let mut histogram = vec![0u64; bins];
                    let width = (hi - lo).max(f64::EPSILON) / bins as f64;
                    for &value in &vals {
                        let index = (((value - lo) / width).floor() as usize).min(bins - 1);
                        histogram[index] += 1;
                    }
                    let tail =
                        ((100.0 - self.cfg.percentile) / 200.0 * vals.len() as f64).floor() as u64;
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
            let span = (high - low).max(f64::EPSILON);
            let scale = span / (qmax - qmin) as f64;
            let zp = if scheme == Scheme::Symmetric { 0 } else {
                ((qmin as f64 - low / scale).round()).clamp(qmin as f64, qmax as f64) as i64
            };
            let mut sat = 0u64;
            let (mut err, mut maxerr, mut n) = (0.0_f64, 0.0_f64, 0u64);
            for s in &active {
                for &v in &s.sample {
                    let raw = (v / scale + zp as f64).round();
                    if raw < qmin as f64 || raw > qmax as f64 {
                        sat += 1;
                    }
                    let recon = (raw.clamp(qmin as f64, qmax as f64) - zp as f64) * scale;
                    let e = (v - recon).abs();
                    err += e;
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
            maxes.push(maxerr);
            counts.push(active.iter().map(|s| s.count).sum());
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
            max_absolute_error: maxes,
            finite_values: counts,
            ignored_non_finite: ignored,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_deterministic() {
        let cfg = Config {
            channels: 2,
            sample_capacity: 8,
            seed: 42,
            ..Config::default()
        };
        let mut a = Calibrator::new(cfg.clone()).unwrap();
        let mut b = Calibrator::new(cfg).unwrap();
        let x: Vec<f32> = (0..1000).map(|i| (i as f32).sin()).collect();
        a.update(&x).unwrap();
        b.update(&x).unwrap();
        assert_eq!(a.retained_sample_values(), 16);
        assert_eq!(
            a.plan(RangeMethod::MinMax, 8, true, Granularity::Channel)
                .unwrap(),
            b.plan(RangeMethod::MinMax, 8, true, Granularity::Channel)
                .unwrap()
        );
    }
    #[test]
    fn ignores_nonfinite_and_handles_empty() {
        let mut c = Calibrator::new(Config {
            channels: 2,
            ..Config::default()
        })
        .unwrap();
        c.update(&[f32::NAN, 1.0]).unwrap();
        let p = c
            .plan(RangeMethod::Percentile, 8, false, Granularity::Channel)
            .unwrap();
        assert_eq!(p.ignored_non_finite, 1);
        assert_eq!(p.finite_values, vec![0, 1]);
    }
}
