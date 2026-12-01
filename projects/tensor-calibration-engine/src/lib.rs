use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    MinMax,
    Percentile,
    Histogram,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub bins: usize,
    pub max_samples: u64,
    #[serde(default = "default_percentile")]
    pub percentile: f64,
    #[serde(default = "default_bits")]
    pub bits: u8,
    #[serde(default)]
    pub symmetric: bool,
}
fn default_percentile() -> f64 {
    99.9
}
fn default_bits() -> u8 {
    8
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Histogram {
    bins: Vec<u64>,
    min: f64,
    max: f64,
    count: u64,
}

impl Histogram {
    pub fn new(bins: usize) -> Result<Self, String> {
        if bins == 0 {
            return Err("bins must be positive".into());
        }
        Ok(Self {
            bins: vec![0; bins],
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            count: 0,
        })
    }
    pub fn observe(&mut self, value: f64, limit: u64) -> Result<(), String> {
        if !value.is_finite() {
            return Err("sample must be finite".into());
        }
        if self.count >= limit {
            return Err("sample limit exceeded".into());
        }
        let next_count = self.count.checked_add(1).ok_or("sample count overflow")?;
        let low = self.min.min(value);
        let high = self.max.max(value);
        let index = if self.count == 0 || low == high {
            0
        } else {
            bin_index(value, low, high, self.bins.len())
        };
        self.bins[index] = self.bins[index]
            .checked_add(1)
            .ok_or("bin count overflow")?;
        self.min = low;
        self.max = high;
        self.count = next_count;
        Ok(())
    }
    pub fn merge(&mut self, other: &Self) -> Result<(), String> {
        if self.bins.len() != other.bins.len() {
            return Err("cannot merge histograms with different bin counts".into());
        }
        let count = self
            .count
            .checked_add(other.count)
            .ok_or("sample count overflow")?;
        let low = self.min.min(other.min);
        let high = self.max.max(other.max);
        let mut bins = vec![0u64; self.bins.len()];
        if count > 0 && low == high {
            bins[0] = count;
        } else {
            for (hist, hlow, hhigh) in [(&*self, self.min, self.max), (other, other.min, other.max)]
            {
                if hist.count == 0 {
                    continue;
                }
                for (i, n) in hist.bins.iter().enumerate() {
                    if *n == 0 {
                        continue;
                    }
                    let center = hlow + (i as f64 + 0.5) / hist.bins.len() as f64 * (hhigh - hlow);
                    let target = bin_index(center, low, high, bins.len());
                    bins[target] = bins[target].checked_add(*n).ok_or("bin count overflow")?;
                }
            }
        }
        self.bins = bins;
        self.min = low;
        self.max = high;
        self.count = count;
        Ok(())
    }
    pub fn count(&self) -> u64 {
        self.count
    }
    pub fn bounds(&self) -> Option<(f64, f64)> {
        (self.count > 0).then_some((self.min, self.max))
    }
}
fn bin_index(value: f64, min: f64, max: f64, bins: usize) -> usize {
    if value <= min || min == max {
        0
    } else if value >= max {
        bins - 1
    } else {
        (((value - min) / (max - min) * bins as f64).floor() as usize).min(bins - 1)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct QuantizationPlan {
    pub strategy: Strategy,
    pub samples: u64,
    pub min: f64,
    pub max: f64,
    pub scale: f64,
    pub zero_point: i64,
    pub clipping_fraction: f64,
    pub estimated_mse: f64,
    pub estimated_rmse: f64,
}

#[derive(Debug, Clone)]
pub struct Calibrator {
    config: Config,
    histogram: Histogram,
    samples: Vec<f64>,
}

impl Calibrator {
    pub fn new(config: Config) -> Result<Self, String> {
        if config.max_samples == 0 {
            return Err("max_samples must be positive".into());
        }
        if !(0.0 < config.percentile && config.percentile <= 100.0) {
            return Err("percentile must be in (0, 100]".into());
        }
        if !(2..=16).contains(&config.bits) {
            return Err("bits must be between 2 and 16".into());
        }
        Ok(Self {
            histogram: Histogram::new(config.bins)?,
            config,
            samples: Vec::new(),
        })
    }
    pub fn observe(&mut self, x: f64) -> Result<(), String> {
        self.histogram.observe(x, self.config.max_samples)?;
        self.samples.push(x);
        Ok(())
    }
    pub fn plan(&self, strategy: Strategy) -> Result<QuantizationPlan, String> {
        if self.samples.is_empty() {
            return Err("at least one sample is required".into());
        }
        let mut sorted = self.samples.clone();
        sorted.sort_by(f64::total_cmp);
        let (min, max) = match strategy {
            Strategy::MinMax => (sorted[0], sorted[sorted.len() - 1]),
            Strategy::Percentile => {
                let tail = (1.0 - self.config.percentile / 100.0) / 2.0;
                (quantile(&sorted, tail), quantile(&sorted, 1.0 - tail))
            }
            Strategy::Histogram => histogram_range(&self.histogram, self.config.percentile),
        };
        make_plan(
            strategy,
            &self.samples,
            min,
            max,
            self.config.bits,
            self.config.symmetric,
        )
    }
    pub fn merge(&mut self, other: &Self) -> Result<(), String> {
        if self.config.bins != other.config.bins
            || self.config.max_samples != other.config.max_samples
            || self.config.percentile != other.config.percentile
            || self.config.bits != other.config.bits
            || self.config.symmetric != other.config.symmetric
        {
            return Err("calibrator configurations differ".into());
        }
        let new_len = self
            .samples
            .len()
            .checked_add(other.samples.len())
            .ok_or("sample count overflow")?;
        if new_len as u64 > self.config.max_samples {
            return Err("sample limit exceeded".into());
        }
        self.histogram.merge(&other.histogram)?;
        self.samples.extend_from_slice(&other.samples);
        Ok(())
    }
}
fn quantile(sorted: &[f64], p: f64) -> f64 {
    let position = p * (sorted.len() - 1) as f64;
    let lo = position.floor() as usize;
    let hi = position.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * (position - lo as f64)
}
fn histogram_range(h: &Histogram, percentile: f64) -> (f64, f64) {
    if h.count == 0 {
        return (0.0, 0.0);
    }
    let tail = ((100.0 - percentile) / 200.0 * h.count as f64).floor() as u64;
    let find = |reverse: bool| {
        let mut cumulative = 0;
        let indexes: Box<dyn Iterator<Item = usize>> = if reverse {
            Box::new((0..h.bins.len()).rev())
        } else {
            Box::new(0..h.bins.len())
        };
        for i in indexes {
            cumulative += h.bins[i];
            if cumulative > tail {
                let width = (h.max - h.min) / h.bins.len() as f64;
                let edge = if reverse {
                    h.min + (i as f64 + 1.0) * width
                } else {
                    h.min + i as f64 * width
                };
                return edge;
            }
        }
        if reverse {
            h.min
        } else {
            h.max
        }
    };
    (find(false), find(true))
}
fn make_plan(
    strategy: Strategy,
    samples: &[f64],
    min: f64,
    max: f64,
    bits: u8,
    symmetric: bool,
) -> Result<QuantizationPlan, String> {
    if !min.is_finite() || !max.is_finite() || min > max {
        return Err("invalid calibration range".into());
    }
    let (qmin, qmax) = if symmetric {
        (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1)
    } else {
        (0, (1i64 << bits) - 1)
    };
    let (rmin, rmax) = if symmetric {
        let m = min.abs().max(max.abs());
        (-m, m)
    } else {
        (min, max)
    };
    let scale = if rmax == rmin {
        1.0
    } else {
        (rmax - rmin) / (qmax - qmin) as f64
    };
    let zero_point = ((qmin as f64 - rmin / scale).round() as i64).clamp(qmin, qmax);
    let mut clipped = 0u64;
    let mut error = 0.0;
    for &x in samples {
        if x < rmin || x > rmax {
            clipped += 1;
        }
        let q = ((x / scale).round() as i64 + zero_point).clamp(qmin, qmax);
        let reconstructed = (q - zero_point) as f64 * scale;
        error += (x - reconstructed).powi(2);
    }
    let mse = error / samples.len() as f64;
    Ok(QuantizationPlan {
        strategy,
        samples: samples.len() as u64,
        min: rmin,
        max: rmax,
        scale,
        zero_point,
        clipping_fraction: clipped as f64 / samples.len() as f64,
        estimated_mse: mse,
        estimated_rmse: mse.sqrt(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> Config {
        Config {
            bins: 16,
            max_samples: 100,
            percentile: 90.0,
            bits: 8,
            symmetric: false,
        }
    }
    #[test]
    fn merge_and_chunk_replay_are_deterministic() {
        let values: Vec<f64> = (0..64).map(|i| (i as f64 - 32.0) / 7.0).collect();
        let mut all = Calibrator::new(config()).unwrap();
        let mut left = Calibrator::new(config()).unwrap();
        let mut right = Calibrator::new(config()).unwrap();
        for (i, x) in values.iter().enumerate() {
            all.observe(*x).unwrap();
            if i % 2 == 0 {
                left.observe(*x).unwrap();
            } else {
                right.observe(*x).unwrap();
            }
        }
        left.merge(&right).unwrap();
        for strategy in [Strategy::MinMax, Strategy::Percentile, Strategy::Histogram] {
            let a = all.plan(strategy).unwrap();
            let b = left.plan(strategy).unwrap();
            assert_eq!(
                (a.min, a.max, a.scale, a.zero_point),
                (b.min, b.max, b.scale, b.zero_point)
            );
            assert!((a.estimated_mse - b.estimated_mse).abs() < 1e-12);
        }
    }
    #[test]
    fn clipping_degenerate_nonfinite_and_limits() {
        let mut c = Calibrator::new(config()).unwrap();
        for x in [0.0, 0.0, 0.0] {
            c.observe(x).unwrap();
        }
        let p = c.plan(Strategy::Percentile).unwrap();
        assert_eq!(p.scale, 1.0);
        assert_eq!(p.estimated_mse, 0.0);
        let mut limited = config();
        limited.max_samples = 1;
        let mut c = Calibrator::new(limited).unwrap();
        c.observe(1.0).unwrap();
        assert!(c.observe(2.0).is_err());
        assert!(c.observe(f64::NAN).is_err());
        let mut c = Calibrator::new(config()).unwrap();
        for x in [0.0, 1.0, 2.0, 3.0, 100.0] {
            c.observe(x).unwrap();
        }
        assert!(c.plan(Strategy::Percentile).unwrap().clipping_fraction > 0.0);
    }
    #[test]
    fn histogram_resource_and_merge_checks() {
        assert!(Histogram::new(0).is_err());
        let mut a = Histogram::new(2).unwrap();
        let b = Histogram::new(3).unwrap();
        assert!(a.merge(&b).is_err());
    }
}
