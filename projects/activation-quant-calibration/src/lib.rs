use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Deserialize)]
pub struct Tensor {
    pub name: Option<String>,
    pub shape: Vec<usize>,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Minmax,
    Percentile,
    Histogram,
}

#[derive(Debug, Clone, Serialize)]
pub struct Metrics {
    pub scale: f64,
    pub zero_point: i64,
    pub mae: f64,
    pub rmse: f64,
    pub saturation_count: usize,
    pub clipping_count: usize,
    pub clipping_rate: f64,
    pub calibration_min: f64,
    pub calibration_max: f64,
}

#[derive(Debug, Serialize)]
pub struct TensorReport {
    pub name: String,
    pub shape: Vec<usize>,
    pub per_tensor: Vec<PolicyReport>,
    pub per_channel: Vec<PolicyReport>,
}
#[derive(Debug, Serialize)]
pub struct PolicyReport {
    pub policy: Policy,
    pub symmetric: Metrics,
    pub asymmetric: Metrics,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u8,
    pub bits: u8,
    pub tensors: Vec<TensorReport>,
}

#[derive(Debug)]
pub struct Error(String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
fn err(message: impl Into<String>) -> Error {
    Error(message.into())
}

#[derive(Default)]
struct Stats {
    count: usize,
    min: f64,
    max: f64,
    sum_sq: f64,
    hist: Vec<u64>,
}
impl Stats {
    fn new(bins: usize) -> Self {
        Self {
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            hist: vec![0; bins],
            ..Self::default()
        }
    }
    fn add(&mut self, x: f64) {
        self.count += 1;
        self.min = self.min.min(x);
        self.max = self.max.max(x);
        self.sum_sq += x * x;
    }
}

fn metrics(
    values: &[f64],
    stats: &Stats,
    policy: Policy,
    percentile: f64,
    bins: usize,
    bits: u8,
    symmetric: bool,
) -> Result<Metrics, Error> {
    let (mut lo, mut hi) = (stats.min, stats.max);
    if policy != Policy::Minmax && lo < hi {
        let tail = ((100.0 - percentile) / 200.0 * stats.count as f64).floor() as usize;
        if policy == Policy::Percentile {
            let mut sorted = values.to_vec();
            sorted.sort_by(f64::total_cmp);
            lo = sorted[tail];
            hi = sorted[sorted.len() - 1 - tail];
        } else {
            let span = hi - lo;
            let mut acc = 0;
            let left = stats
                .hist
                .iter()
                .position(|n| {
                    acc += *n as usize;
                    acc > tail
                })
                .unwrap_or(0);
            acc = 0;
            let right = stats
                .hist
                .iter()
                .rposition(|n| {
                    acc += *n as usize;
                    acc > tail
                })
                .unwrap_or(bins - 1);
            lo += left as f64 * span / bins as f64;
            hi = stats.min + (right + 1) as f64 * span / bins as f64;
        }
    }
    let (qmin, qmax) = if symmetric {
        (-(1_i64 << (bits - 1)), (1_i64 << (bits - 1)) - 1)
    } else {
        (0, (1_i64 << bits) - 1)
    };
    if symmetric {
        let bound = lo.abs().max(hi.abs());
        lo = -bound;
        hi = bound;
    }
    lo = lo.min(0.0);
    hi = hi.max(0.0);
    let scale = if hi == lo {
        1.0
    } else if symmetric {
        hi / qmax as f64
    } else {
        (hi - lo) / (qmax - qmin) as f64
    };
    let zp = if symmetric {
        0
    } else {
        ((qmin as f64 - lo / scale).round() as i64).clamp(qmin, qmax)
    };
    let mut abs = 0.0;
    let mut sq = 0.0;
    let mut saturated = 0;
    let mut clipped = 0;
    for &x in values {
        if x < lo || x > hi {
            clipped += 1;
        }
        let raw = (x / scale + zp as f64).round() as i64;
        if raw < qmin || raw > qmax {
            saturated += 1;
        }
        let q = raw.clamp(qmin, qmax);
        let e = x - (q - zp) as f64 * scale;
        abs += e.abs();
        sq += e * e;
    }
    Ok(Metrics {
        scale,
        zero_point: zp,
        mae: abs / values.len() as f64,
        rmse: (sq / values.len() as f64).sqrt(),
        saturation_count: saturated,
        clipping_count: clipped,
        clipping_rate: clipped as f64 / values.len() as f64,
        calibration_min: lo,
        calibration_max: hi,
    })
}

fn summarize(
    values: &[f64],
    policy: Policy,
    percentile: f64,
    bins: usize,
    bits: u8,
) -> Result<PolicyReport, Error> {
    let mut stats = Stats::new(bins);
    for &x in values {
        stats.add(x);
    }
    // Fixed-bin accumulation is deterministic; the observed range defines bin placement at report time.
    if stats.max > stats.min {
        for &x in values {
            let i =
                (((x - stats.min) / (stats.max - stats.min) * bins as f64) as usize).min(bins - 1);
            stats.hist[i] += 1;
        }
    }
    Ok(PolicyReport {
        policy,
        symmetric: metrics(values, &stats, policy, percentile, bins, bits, true)?,
        asymmetric: metrics(values, &stats, policy, percentile, bins, bits, false)?,
    })
}

pub fn analyze(
    tensors: Vec<Tensor>,
    bits: u8,
    axis: usize,
    percentile: f64,
    bins: usize,
    max_values: usize,
) -> Result<Report, Error> {
    if !(2..=16).contains(&bits) {
        return Err(err("bits must be in [2, 16]"));
    }
    if !percentile.is_finite() || percentile <= 0.0 || percentile > 100.0 {
        return Err(err("percentile must be in (0, 100]"));
    }
    if !(2..=65_536).contains(&bins) {
        return Err(err("histogram bins must be in [2, 65536]"));
    }
    let mut total = 0;
    let mut reports = Vec::new();
    for (index, t) in tensors.into_iter().enumerate() {
        if t.shape.is_empty()
            || t.shape.contains(&0)
            || t.shape.iter().product::<usize>() != t.values.len()
        {
            return Err(err(format!(
                "tensor {} has invalid shape/value count",
                index + 1
            )));
        }
        total += t.values.len();
        if total > max_values {
            return Err(err("input exceeds max_values"));
        }
        if t.values.iter().any(|v| !v.is_finite()) {
            return Err(err("values must be finite"));
        }
        if axis >= t.shape.len() {
            return Err(err("axis is out of range"));
        }
        let width = t.shape[axis];
        let stride = t.shape[axis + 1..].iter().product::<usize>();
        let outer = t.shape[..axis].iter().product::<usize>();
        let policies = [Policy::Minmax, Policy::Percentile, Policy::Histogram];
        let make = |group: &[f64]| -> Result<Vec<PolicyReport>, Error> {
            policies
                .iter()
                .map(|p| summarize(group, *p, percentile, bins, bits))
                .collect()
        };
        let all = make(&t.values)?;
        let mut channels = Vec::new();
        for c in 0..width {
            let mut vals = Vec::new();
            for o in 0..outer {
                let start = (o * width + c) * stride;
                vals.extend_from_slice(&t.values[start..start + stride]);
            }
            channels.extend(make(&vals)?);
        }
        reports.push(TensorReport {
            name: t.name.unwrap_or_else(|| format!("tensor_{}", index + 1)),
            shape: t.shape,
            per_tensor: all,
            per_channel: channels,
        });
    }
    if reports.is_empty() {
        return Err(err("at least one tensor is required"));
    }
    Ok(Report {
        schema_version: 1,
        bits,
        tensors: reports,
    })
}
