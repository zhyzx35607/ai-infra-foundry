use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    MinMax,
    Percentile,
    Histogram,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Quantization {
    Symmetric,
    Asymmetric,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub method: Method,
    pub quantization: Quantization,
    pub bits: u8,
    #[serde(default = "default_percentile")]
    pub percentile: f64,
    #[serde(default = "default_bins")]
    pub bins: usize,
    #[serde(default = "default_limit")]
    pub max_samples: usize,
}
fn default_percentile() -> f64 {
    99.9
}
fn default_bins() -> usize {
    2048
}
fn default_limit() -> usize {
    1_000_000
}

#[derive(Debug, Clone, Serialize)]
pub struct ResultRow {
    pub method: Method,
    pub quantization: Quantization,
    pub bits: u8,
    pub samples: usize,
    pub histogram_bins: usize,
    pub sample_memory_bytes: usize,
    pub min: f64,
    pub max: f64,
    pub scale: f64,
    pub zero_point: i64,
    pub clipping_rate: f64,
    pub mean_absolute_error: f64,
    pub max_absolute_error: f64,
}

#[derive(Debug)]
pub enum CalibrationError {
    Invalid(String),
    SampleLimit,
}
impl fmt::Display for CalibrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => f.write_str(s),
            Self::SampleLimit => f.write_str("sample limit exceeded"),
        }
    }
}
impl std::error::Error for CalibrationError {}

pub fn calibrate<I>(samples: I, config: &Config) -> Result<ResultRow, CalibrationError>
where
    I: IntoIterator<Item = f64>,
{
    if !(2..=16).contains(&config.bits) {
        return Err(CalibrationError::Invalid("bits must be in 2..=16".into()));
    }
    if config.max_samples == 0 {
        return Err(CalibrationError::Invalid(
            "max_samples must be positive".into(),
        ));
    }
    if config.method == Method::Histogram && !(2..=65_536).contains(&config.bins) {
        return Err(CalibrationError::Invalid(
            "histogram bins must be in 2..=65536".into(),
        ));
    }
    if config.method == Method::Percentile
        && (!config.percentile.is_finite()
            || !(0.0..=100.0).contains(&config.percentile)
            || config.percentile == 0.0)
    {
        return Err(CalibrationError::Invalid(
            "percentile must be in (0, 100]".into(),
        ));
    }
    let mut values = Vec::with_capacity(config.max_samples);
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    for value in samples {
        if !value.is_finite() {
            return Err(CalibrationError::Invalid("samples must be finite".into()));
        }
        if values.len() == config.max_samples {
            return Err(CalibrationError::SampleLimit);
        }
        min = min.min(value);
        max = max.max(value);
        values.push(value);
    }
    if values.is_empty() {
        return Err(CalibrationError::Invalid(
            "at least one sample is required".into(),
        ));
    }
    let mut lo = min;
    let mut hi = max;
    if values.len() > 1 && config.method != Method::MinMax && max > min {
        match config.method {
            Method::MinMax => {}
            Method::Percentile => {
                let mut sorted = values.clone();
                sorted.sort_by(f64::total_cmp);
                let tail = (100.0 - config.percentile) / 200.0;
                lo = sorted[((tail * sorted.len() as f64).floor() as usize).min(sorted.len() - 1)];
                hi = sorted[(((1.0 - tail) * sorted.len() as f64).ceil() as usize)
                    .saturating_sub(1)
                    .min(sorted.len() - 1)];
            }
            Method::Histogram => {
                let mut hist = vec![0usize; config.bins];
                let width = (max - min) / config.bins as f64;
                for &v in &values {
                    let i = (((v - min) / width).floor() as usize).min(config.bins - 1);
                    hist[i] += 1;
                }
                let cut =
                    ((100.0 - config.percentile) / 200.0 * values.len() as f64).floor() as usize;
                let mut cumulative = 0usize;
                let mut left = 0usize;
                for (i, n) in hist.iter().enumerate() {
                    cumulative += n;
                    if cumulative > cut {
                        left = i;
                        break;
                    }
                }
                cumulative = 0;
                let mut right = config.bins - 1;
                for (i, n) in hist.iter().enumerate().rev() {
                    cumulative += n;
                    if cumulative > cut {
                        right = i;
                        break;
                    }
                }
                lo = min + left as f64 * width;
                hi = min + (right + 1) as f64 * width;
            }
        }
    }
    let (qmin, qmax) = match config.quantization {
        Quantization::Symmetric => (
            -(1i64 << (config.bits - 1)),
            (1i64 << (config.bits - 1)) - 1,
        ),
        Quantization::Asymmetric => (0, (1i64 << config.bits) - 1),
    };
    let (scale, zp) = if config.quantization == Quantization::Symmetric {
        let bound = lo.abs().max(hi.abs());
        let scale = if bound == 0.0 {
            1.0
        } else {
            bound / (qmax as f64)
        };
        (scale, 0)
    } else {
        let scale = if hi == lo {
            1.0
        } else {
            (hi - lo) / (qmax - qmin) as f64
        };
        let zp = ((qmin as f64 - lo / scale).round() as i64).clamp(qmin, qmax);
        (scale, zp)
    };
    let mut clipped = 0usize;
    let mut total = 0.0f64;
    let mut maxerr = 0.0f64;
    for &v in &values {
        if v < lo || v > hi {
            clipped += 1;
        }
        let q = ((v / scale).round() as i64 + zp).clamp(qmin, qmax);
        let err = (v - (q - zp) as f64 * scale).abs();
        total += err;
        maxerr = maxerr.max(err);
    }
    let bin_count = if config.method == Method::Histogram && max > min {
        config.bins
    } else {
        0
    };
    Ok(ResultRow {
        method: config.method,
        quantization: config.quantization,
        bits: config.bits,
        samples: values.len(),
        histogram_bins: bin_count,
        sample_memory_bytes: values.len() * std::mem::size_of::<f64>(),
        min: lo,
        max: hi,
        scale,
        zero_point: zp,
        clipping_rate: clipped as f64 / values.len() as f64,
        mean_absolute_error: total / values.len() as f64,
        max_absolute_error: maxerr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cfg(method: Method, q: Quantization) -> Config {
        Config {
            method,
            quantization: q,
            bits: 8,
            percentile: 90.0,
            bins: 64,
            max_samples: 100,
        }
    }
    #[test]
    fn bounded_calibration_and_error_metrics() {
        let samples = [-1.0, -0.5, 0.0, 0.5, 1.0, 20.0];
        let mut percentile_config = cfg(Method::Percentile, Quantization::Asymmetric);
        percentile_config.percentile = 50.0;
        let r = calibrate(samples, &percentile_config).unwrap();
        assert_eq!(r.samples, 6);
        assert!(r.clipping_rate > 0.0);
        assert!(r.mean_absolute_error > 0.0);
        let h = calibrate(samples, &cfg(Method::Histogram, Quantization::Symmetric)).unwrap();
        assert_eq!(h.histogram_bins, 64);
        assert!(h.scale.is_finite());
    }
    #[test]
    fn rejects_nonfinite_and_over_limit() {
        assert!(calibrate([f64::NAN], &cfg(Method::MinMax, Quantization::Symmetric)).is_err());
        let mut c = cfg(Method::MinMax, Quantization::Symmetric);
        c.max_samples = 1;
        assert!(matches!(
            calibrate([1.0, 2.0], &c),
            Err(CalibrationError::SampleLimit)
        ));
    }
}
