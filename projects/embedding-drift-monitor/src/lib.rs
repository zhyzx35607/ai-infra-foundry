use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Moments {
    pub count: u64,
    pub mean: f64,
    m2: f64,
}
impl Default for Moments {
    fn default() -> Self {
        Self {
            count: 0,
            mean: 0.0,
            m2: 0.0,
        }
    }
}
impl Moments {
    fn add(&mut self, x: f64) {
        self.count += 1;
        let d = x - self.mean;
        self.mean += d / self.count as f64;
        self.m2 += d * (x - self.mean);
    }
    pub fn variance(&self) -> f64 {
        if self.count > 1 {
            self.m2 / (self.count - 1) as f64
        } else {
            0.0
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Histogram {
    pub low: f64,
    pub high: f64,
    pub bins: usize,
    pub counts: Vec<u64>,
    pub underflow: u64,
    pub overflow: u64,
}
impl Histogram {
    fn new(low: f64, high: f64, bins: usize) -> Self {
        Self {
            low,
            high,
            bins,
            counts: vec![0; bins],
            underflow: 0,
            overflow: 0,
        }
    }
    fn add(&mut self, x: f64) {
        if x < self.low {
            self.underflow += 1
        } else if x > self.high {
            self.overflow += 1
        } else {
            let i = (((x - self.low) / (self.high - self.low) * self.bins as f64) as usize)
                .min(self.bins - 1);
            self.counts[i] += 1;
        }
    }
    pub fn distance(&self, other: &Self) -> f64 {
        let a = self.underflow + self.overflow + self.counts.iter().sum::<u64>();
        let b = other.underflow + other.overflow + other.counts.iter().sum::<u64>();
        if a == 0 || b == 0 {
            return 0.0;
        }
        let (mut x, mut y) = (
            self.underflow as f64 / a as f64,
            other.underflow as f64 / b as f64,
        );
        let mut d = (x - y).abs();
        for (i, j) in self.counts.iter().zip(&other.counts) {
            x += *i as f64 / a as f64;
            y += *j as f64 / b as f64;
            d = d.max((x - y).abs())
        }
        d
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub dimension: usize,
    pub count: u64,
    pub dimensions: Vec<Moments>,
    pub norm: Moments,
    pub norm_histogram: Histogram,
}
impl Summary {
    pub fn new(dimension: usize, bins: usize) -> Result<Self, String> {
        if dimension == 0 || bins < 2 {
            return Err("dimension must be positive and bins at least 2".into());
        }
        Ok(Self {
            dimension,
            count: 0,
            dimensions: vec![Moments::default(); dimension],
            norm: Moments::default(),
            norm_histogram: Histogram::new(0.0, (dimension as f64).sqrt() * 10.0 + 10.0, bins),
        })
    }
    pub fn add(&mut self, v: &[f64], max_samples: u64) -> Result<(), String> {
        if v.len() != self.dimension {
            return Err(format!(
                "expected dimension {}, got {}",
                self.dimension,
                v.len()
            ));
        }
        if v.iter().any(|x| !x.is_finite()) {
            return Err("embedding values must be finite".into());
        }
        if self.count >= max_samples {
            return Err(format!("sample limit {max_samples} exceeded"));
        }
        let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        for (m, x) in self.dimensions.iter_mut().zip(v) {
            m.add(*x)
        }
        self.norm.add(n);
        self.norm_histogram.add(n);
        self.count += 1;
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub min_samples: u64,
    pub standardized_shift: f64,
    pub norm_cdf: f64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            min_samples: 30,
            standardized_shift: 3.0,
            norm_cdf: 0.2,
        }
    }
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub status: String,
    pub explanation: String,
    pub reference_count: u64,
    pub current_count: u64,
    pub max_standardized_shift: f64,
    pub norm_cdf_distance: f64,
}
pub fn compare(reference: &Summary, current: &Summary, policy: &Policy) -> Result<Report, String> {
    if reference.dimension != current.dimension || reference.dimension != reference.dimensions.len()
    {
        return Err("incompatible summary dimensions".into());
    }
    if policy.min_samples == 0 || policy.standardized_shift <= 0.0 || policy.norm_cdf <= 0.0 {
        return Err("thresholds and minimum samples must be positive".into());
    }
    let dist = reference.norm_histogram.distance(&current.norm_histogram);
    if reference.count < policy.min_samples || current.count < policy.min_samples {
        return Ok(Report {
            status: "insufficient_evidence".into(),
            explanation: format!(
                "need at least {} samples in each summary",
                policy.min_samples
            ),
            reference_count: reference.count,
            current_count: current.count,
            max_standardized_shift: 0.0,
            norm_cdf_distance: dist,
        });
    }
    let mut max: f64 = 0.0;
    for (a, b) in reference.dimensions.iter().zip(&current.dimensions) {
        let scale = a.variance().sqrt().max(1e-12);
        max = max.max((b.mean - a.mean).abs() / scale)
    }
    let drift = max >= policy.standardized_shift || dist >= policy.norm_cdf;
    Ok(Report {
        status: if drift { "drift_detected" } else { "stable" }.into(),
        explanation: if drift {
            "one or more configured drift thresholds were exceeded"
        } else {
            "all configured drift metrics are within thresholds"
        }
        .into(),
        reference_count: reference.count,
        current_count: current.count,
        max_standardized_shift: max,
        norm_cdf_distance: dist,
    })
}
pub fn ingest<R: BufRead>(
    reader: R,
    summary: &mut Summary,
    max_samples: u64,
    max_line_bytes: usize,
) -> Result<u64, String> {
    let mut rows = 0;
    for (line_no, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.len() > max_line_bytes {
            return Err(format!("line {} exceeds byte limit", line_no + 1));
        }
        if line.trim().is_empty() {
            continue;
        }
        let val: serde_json::Value =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        let arr = val
            .get("embedding")
            .unwrap_or(&val)
            .as_array()
            .ok_or_else(|| format!("line {}: expected numeric vector", line_no + 1))?;
        let mut v = Vec::with_capacity(arr.len());
        for x in arr {
            v.push(
                x.as_f64().ok_or_else(|| {
                    format!("line {}: expected finite numeric vector", line_no + 1)
                })?,
            )
        }
        summary
            .add(&v, max_samples)
            .map_err(|e| format!("line {}: {e}", line_no + 1))?;
        rows += 1
    }
    Ok(rows)
}
pub fn write_json<W: Write, T: Serialize>(mut out: W, value: &T) -> Result<(), String> {
    serde_json::to_writer(&mut out, value).map_err(|e| e.to_string())?;
    out.write_all(b"\n").map_err(|e| e.to_string())
}
