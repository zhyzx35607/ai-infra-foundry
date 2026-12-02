use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_DIMENSION: usize = 2_000_000;
pub const MAX_HISTOGRAM_CELLS: usize = 2_000_000;
pub const MAX_PROJECTIONS: usize = 1024;
pub const MAX_LINE_BYTES: usize = 1_000_000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Moments {
    pub count: u64,
    pub mean: f64,
    m2: f64,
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
    fn add(&mut self, x: f64) {
        if x < self.low {
            self.underflow += 1
        } else if x > self.high {
            self.overflow += 1
        } else {
            let i = (((x - self.low) / (self.high - self.low) * self.counts.len() as f64) as usize)
                .min(self.counts.len() - 1);
            self.counts[i] += 1;
        }
    }
    pub fn cdf_distance(&self, other: &Self) -> f64 {
        let (a, b) = (self.total(), other.total());
        if a == 0 || b == 0 {
            return 0.0;
        }
        let (mut ca, mut cb) = (
            self.underflow as f64 / a as f64,
            other.underflow as f64 / b as f64,
        );
        let mut d = (ca - cb).abs();
        for (x, y) in self.counts.iter().zip(&other.counts) {
            ca += *x as f64 / a as f64;
            cb += *y as f64 / b as f64;
            d = d.max((ca - cb).abs());
        }
        d
    }
    fn total(&self) -> u64 {
        self.underflow + self.overflow + self.counts.iter().sum::<u64>()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub schema_version: u32,
    pub dimension: usize,
    pub count: u64,
    pub dimensions: Vec<Moments>,
    pub histograms: Vec<Histogram>,
    pub projection: Vec<Moments>,
    pub projection_seed: u64,
    pub projection_count: usize,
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
        if dimension == 0
            || dimension > MAX_DIMENSION
            || bins < 2
            || dimension.checked_mul(bins).is_none()
            || dimension * bins > MAX_HISTOGRAM_CELLS
            || projection_count > MAX_PROJECTIONS
        {
            return Err("dimension, bins, or projection count exceeds supported limits".into());
        }
        let range = (dimension as f64).sqrt() * 10.0 + 10.0;
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            dimension,
            count: 0,
            dimensions: vec![Moments::default(); dimension],
            histograms: (0..dimension)
                .map(|_| Histogram::new(-range, range, bins))
                .collect(),
            projection: vec![Moments::default(); projection_count],
            projection_seed: seed,
            projection_count,
        })
    }
    pub fn retained_bytes(&self) -> usize {
        self.dimensions.len() * std::mem::size_of::<Moments>()
            + self
                .histograms
                .iter()
                .map(|h| h.counts.len() * 8 + 32)
                .sum::<usize>()
            + self.projection.len() * std::mem::size_of::<Moments>()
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
        for (i, x) in v.iter().enumerate() {
            self.dimensions[i].add(*x);
            self.histograms[i].add(*x)
        }
        for (j, m) in self.projection.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (i, x) in v.iter().enumerate() {
                if projection_sign(self.projection_seed, j, i) > 0 {
                    sum += x
                } else {
                    sum -= x
                }
            }
            m.add(sum / (self.dimension as f64).sqrt());
        }
        self.count += 1;
        Ok(())
    }
}
fn projection_sign(seed: u64, row: usize, col: usize) -> i8 {
    let mut x = seed
        ^ (row as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ (col as u64).wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    if x & 1 == 0 {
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
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            min_samples: 30,
            standardized_shift: 3.0,
            histogram_cdf: 0.2,
            variance_ratio: 2.0,
            projection_shift: 3.0,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimensionSignal {
    pub dimension: usize,
    pub standardized_mean_shift: f64,
    pub variance_ratio: f64,
    pub histogram_cdf: f64,
    pub alerted: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub status: String,
    pub explanation: String,
    pub reference_count: u64,
    pub current_count: u64,
    pub max_standardized_shift: f64,
    pub max_variance_ratio: f64,
    pub max_histogram_cdf: f64,
    pub max_projection_shift: f64,
    pub affected_dimensions: Vec<usize>,
    pub dimensions: Vec<DimensionSignal>,
}
pub fn compare(r: &Summary, c: &Summary, p: &Policy) -> Result<Report, String> {
    validate_summary(r)?;
    validate_summary(c)?;
    if r.dimension != c.dimension
        || r.histograms.len() != c.histograms.len()
        || r.projection_count != c.projection_count
        || r.projection_seed != c.projection_seed
    {
        return Err("incompatible summary dimensions or projection configuration".into());
    }
    if p.min_samples == 0
        || [
            p.standardized_shift,
            p.histogram_cdf,
            p.variance_ratio,
            p.projection_shift,
        ]
        .iter()
        .any(|x| !x.is_finite() || *x <= 0.0)
    {
        return Err("thresholds and minimum samples must be positive and finite".into());
    }
    let enough = r.count >= p.min_samples && c.count >= p.min_samples;
    let (mut max_shift, mut max_var, mut max_cdf, mut max_proj) = (0.0f64, 1.0f64, 0.0f64, 0.0f64);
    let mut dims = Vec::new();
    for i in 0..r.dimension {
        let (a, b) = (&r.dimensions[i], &c.dimensions[i]);
        let shift = (b.mean - a.mean).abs() / a.variance().sqrt().max(1e-12);
        let ar = a.variance();
        let br = b.variance();
        let vr = if ar.max(br) <= 1e-24 {
            1.0
        } else {
            (br.max(1e-24) / ar.max(1e-24)).max(ar.max(1e-24) / br.max(1e-24))
        };
        let cdf = r.histograms[i].cdf_distance(&c.histograms[i]);
        let alerted = enough
            && (shift >= p.standardized_shift || vr >= p.variance_ratio || cdf >= p.histogram_cdf);
        max_shift = max_shift.max(shift);
        max_var = max_var.max(vr);
        max_cdf = max_cdf.max(cdf);
        dims.push(DimensionSignal {
            dimension: i,
            standardized_mean_shift: shift,
            variance_ratio: vr,
            histogram_cdf: cdf,
            alerted,
        });
    }
    for (a, b) in r.projection.iter().zip(&c.projection) {
        let shift = (b.mean - a.mean).abs() / a.variance().sqrt().max(1e-12);
        max_proj = max_proj.max(shift)
    }
    let affected = dims
        .iter()
        .filter(|d| d.alerted)
        .map(|d| d.dimension)
        .collect::<Vec<_>>();
    let drift = !affected.is_empty() || (enough && max_proj >= p.projection_shift);
    let status = if !enough {
        "insufficient_evidence"
    } else if drift {
        "drift_detected"
    } else {
        "stable"
    }
    .to_string();
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        status: status.clone(),
        explanation: if !enough {
            format!("need at least {} samples in each summary", p.min_samples)
        } else if drift {
            "one or more configured dimension or projection thresholds were exceeded".into()
        } else {
            "all configured drift metrics are within thresholds".into()
        },
        reference_count: r.count,
        current_count: c.count,
        max_standardized_shift: max_shift,
        max_variance_ratio: max_var,
        max_histogram_cdf: max_cdf,
        max_projection_shift: max_proj,
        affected_dimensions: affected,
        dimensions: dims,
    })
}
pub fn validate_summary(s: &Summary) -> Result<(), String> {
    let bins = s.histograms.first().map_or(0, |h| h.counts.len());
    if s.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "unsupported summary schema version {}",
            s.schema_version
        ));
    }
    if s.dimension == 0
        || s.dimensions.len() != s.dimension
        || s.histograms.len() != s.dimension
        || s.projection.len() != s.projection_count
        || s.dimension > MAX_DIMENSION
        || s.projection_count > MAX_PROJECTIONS
        || s.dimension.checked_mul(bins).is_none()
        || s.dimension * bins > MAX_HISTOGRAM_CELLS
        || s.dimensions.iter().any(|m| !m.mean.is_finite() || !m.variance().is_finite())
    {
        return Err("invalid summary shape".into());
    }
    if s.histograms
        .iter()
        .any(|h| h.counts.len() < 2 || !h.low.is_finite() || !h.high.is_finite() || h.low >= h.high)
    {
        return Err("invalid summary histogram configuration".into());
    }
    if s.histograms.iter().any(|h| h.counts.len() != bins) {
        return Err("inconsistent summary histogram shapes".into());
    }
    Ok(())
}
pub fn ingest<R: BufRead>(
    reader: R,
    summary: &mut Summary,
    max_samples: u64,
    max_line_bytes: usize,
) -> Result<u64, String> {
    let max_line_bytes = max_line_bytes.min(MAX_LINE_BYTES);
    let mut rows = 0;
    for (line_no, line) in reader.split(b'\n').enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.len() > max_line_bytes {
            return Err(format!("line {} exceeds byte limit", line_no + 1));
        }
        let line = String::from_utf8(line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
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
        let v = arr
            .iter()
            .map(|x| {
                x.as_f64()
                    .ok_or_else(|| format!("line {}: expected finite numeric vector", line_no + 1))
            })
            .collect::<Result<Vec<_>, _>>()?;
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
