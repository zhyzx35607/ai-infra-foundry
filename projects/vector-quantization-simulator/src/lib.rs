use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

pub const MAX_VECTORS: usize = 100_000;
pub const MAX_QUERIES: usize = 10_000;
pub const MAX_DIMENSION: usize = 4096;
pub const MAX_CELLS: usize = 100_000_000;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dataset {
    pub vectors: Vec<Vec<f32>>,
    pub queries: Vec<Vec<f32>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Quantizer {
    Scalar {
        bits: u8,
    },
    Product {
        bits: u8,
        subvectors: usize,
        iterations: usize,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct Metrics {
    pub quantizer: Quantizer,
    pub recall_at_k: f64,
    pub mean_squared_error: f64,
    pub estimated_bytes: u64,
}

impl Dataset {
    pub fn validate(&self) -> Result<usize, String> {
        if self.vectors.is_empty() || self.queries.is_empty() {
            return Err("vectors and queries must be nonempty".into());
        }
        if self.vectors.len() > MAX_VECTORS || self.queries.len() > MAX_QUERIES {
            return Err("dataset exceeds row bounds".into());
        }
        let d = self.vectors[0].len();
        if d == 0 || d > MAX_DIMENSION {
            return Err("dimension is outside supported bounds".into());
        }
        if self
            .vectors
            .iter()
            .chain(&self.queries)
            .any(|v| v.len() != d || v.iter().any(|x| !x.is_finite()))
        {
            return Err("vectors must have equal dimensions and finite values".into());
        }
        if self
            .vectors
            .len()
            .checked_mul(d)
            .filter(|n| *n <= MAX_CELLS)
            .is_none()
        {
            return Err("dataset exceeds cell bound".into());
        }
        Ok(d)
    }
}

#[derive(Clone)]
enum Encoded {
    Scalar {
        min: Vec<f64>,
        step: Vec<f64>,
        levels: u32,
        codes: Vec<u32>,
    },
    Product {
        d: usize,
        parts: usize,
        bits: u8,
        books: Vec<Vec<Vec<f32>>>,
        codes: Vec<Vec<usize>>,
    },
}

impl Encoded {
    fn train(data: &[Vec<f32>], q: &Quantizer) -> Result<Self, String> {
        let d = data[0].len();
        match *q {
            Quantizer::Scalar { bits } => {
                if !(1..=16).contains(&bits) {
                    return Err("scalar bits must be in 1..=16".into());
                }
                let levels = (1u32 << bits) - 1;
                let (min, max) = extrema(data, d);
                let min: Vec<f64> = min.into_iter().map(f64::from).collect();
                let max: Vec<f64> = max.into_iter().map(f64::from).collect();
                let step: Vec<f64> = min
                    .iter()
                    .zip(&max)
                    .map(|(a, b)| (b - a) / levels as f64)
                    .collect();
                let mut codes = Vec::with_capacity(data.len() * d);
                for v in data {
                    for j in 0..d {
                        codes.push(if step[j] == 0.0 {
                            0
                        } else {
                            (((f64::from(v[j]) - min[j]) / step[j]).round() as u32).min(levels)
                        });
                    }
                }
                Ok(Self::Scalar {
                    min,
                    step,
                    levels,
                    codes,
                })
            }
            Quantizer::Product {
                bits,
                subvectors,
                iterations,
            } => {
                if !(1..=8).contains(&bits)
                    || subvectors == 0
                    || subvectors > d
                    || !d.is_multiple_of(subvectors)
                    || iterations == 0
                    || iterations > 100
                {
                    return Err("invalid product quantizer layout, bits, or iterations".into());
                }
                let width = d / subvectors;
                let count = 1usize << bits;
                let mut books = Vec::with_capacity(subvectors);
                let mut codes = vec![vec![0; subvectors]; data.len()];
                for part in 0..subvectors {
                    let lo = part * width;
                    let hi = lo + width;
                    let samples: Vec<Vec<f32>> = data.iter().map(|v| v[lo..hi].to_vec()).collect();
                    let mut centers = Vec::with_capacity(count);
                    for i in 0..count {
                        centers.push(
                            samples[(i * samples.len() / count).min(samples.len() - 1)].clone(),
                        );
                    }
                    for _ in 0..iterations {
                        let mut sums = vec![vec![0.0; width]; count];
                        let mut nums = vec![0usize; count];
                        for (sample, row_codes) in samples.iter().zip(&mut codes) {
                            let c = nearest(sample, &centers);
                            row_codes[part] = c;
                            nums[c] += 1;
                            for j in 0..width {
                                sums[c][j] += sample[j];
                            }
                        }
                        for c in 0..count {
                            if nums[c] > 0 {
                                for j in 0..width {
                                    centers[c][j] = sums[c][j] / nums[c] as f32;
                                }
                            }
                        }
                    }
                    books.push(centers);
                }
                Ok(Self::Product {
                    d,
                    parts: subvectors,
                    bits,
                    books,
                    codes,
                })
            }
        }
    }
    fn decode(&self, row: usize) -> Vec<f32> {
        match self {
            Self::Scalar {
                min,
                step,
                levels,
                codes,
            } => (0..min.len())
                .map(|j| (min[j] + step[j] * codes[row * min.len() + j].min(*levels) as f64) as f32)
                .collect(),
            Self::Product {
                d,
                parts,
                books,
                codes,
                ..
            } => {
                let mut v = Vec::with_capacity(*d);
                for p in 0..*parts {
                    v.extend_from_slice(&books[p][codes[row][p]]);
                }
                v
            }
        }
    }
    fn bytes(&self) -> u64 {
        match self {
            Self::Scalar { codes, levels, .. } => {
                (codes.len() * (32 - levels.leading_zeros()) as usize).div_ceil(8) as u64
            }
            Self::Product {
                codes, bits, books, ..
            } => {
                ((codes.len() * (*bits as usize)).div_ceil(8)
                    + books
                        .iter()
                        .map(|b| b.len() * b[0].len() * 4)
                        .sum::<usize>()) as u64
            }
        }
    }
}

fn extrema(data: &[Vec<f32>], d: usize) -> (Vec<f32>, Vec<f32>) {
    let mut lo = vec![f32::INFINITY; d];
    let mut hi = vec![f32::NEG_INFINITY; d];
    for v in data {
        for j in 0..d {
            lo[j] = lo[j].min(v[j]);
            hi[j] = hi[j].max(v[j]);
        }
    }
    (lo, hi)
}
fn distance(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let z = (*x as f64) - (*y as f64);
            z * z
        })
        .sum()
}
fn nearest(v: &[f32], centers: &[Vec<f32>]) -> usize {
    centers
        .iter()
        .enumerate()
        .min_by(|(ia, a), (ib, b)| distance(v, a).total_cmp(&distance(v, b)).then(ia.cmp(ib)))
        .map(|(i, _)| i)
        .unwrap_or(0)
}
fn ranking(q: &[f32], data: &[Vec<f32>], k: usize) -> Vec<usize> {
    let mut ids: Vec<usize> = (0..data.len()).collect();
    ids.sort_by(|a, b| {
        distance(q, &data[*a])
            .total_cmp(&distance(q, &data[*b]))
            .then(a.cmp(b))
    });
    ids.truncate(k);
    ids
}

pub fn evaluate(data: &Dataset, quantizer: Quantizer, k: usize) -> Result<Metrics, String> {
    let d = data.validate()?;
    if k == 0 || k > data.vectors.len() {
        return Err("k must be in 1..=vector count".into());
    }
    let encoded = Encoded::train(&data.vectors, &quantizer)?;
    let reconstructed: Vec<Vec<f32>> = (0..data.vectors.len()).map(|i| encoded.decode(i)).collect();
    let mse = data
        .vectors
        .iter()
        .zip(&reconstructed)
        .map(|(a, b)| distance(a, b))
        .sum::<f64>()
        / (data.vectors.len() * d) as f64;
    let mut hits = 0usize;
    let mut total = 0usize;
    for q in &data.queries {
        let exact = ranking(q, &data.vectors, k);
        let approx = ranking(q, &reconstructed, k);
        for id in approx {
            if exact.contains(&id) {
                hits += 1;
            }
            total += 1;
        }
    }
    Ok(Metrics {
        quantizer,
        recall_at_k: hits as f64 / total as f64,
        mean_squared_error: mse,
        estimated_bytes: encoded.bytes(),
    })
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sweep {
    pub memory_budget_bytes: u64,
    pub k: usize,
    pub scalar_bits: Vec<u8>,
    pub product_bits: Vec<u8>,
    pub subvectors: Vec<usize>,
    #[serde(default = "default_iterations")]
    pub iterations: usize,
}
fn default_iterations() -> usize {
    8
}
pub fn sweep(data: &Dataset, spec: &Sweep) -> Result<Vec<Metrics>, String> {
    if spec.memory_budget_bytes == 0
        || spec.scalar_bits.is_empty()
        || spec.product_bits.is_empty()
        || spec.subvectors.is_empty()
    {
        return Err("sweep lists and memory budget must be nonempty".into());
    }
    if spec.scalar_bits.len() + spec.product_bits.len() * spec.subvectors.len() > 1024 {
        return Err("sweep exceeds 1024 configurations".into());
    }
    let mut results = Vec::new();
    for bits in &spec.scalar_bits {
        let m = evaluate(data, Quantizer::Scalar { bits: *bits }, spec.k)?;
        if m.estimated_bytes <= spec.memory_budget_bytes {
            results.push(m);
        }
    }
    for bits in &spec.product_bits {
        for parts in &spec.subvectors {
            let m = evaluate(
                data,
                Quantizer::Product {
                    bits: *bits,
                    subvectors: *parts,
                    iterations: spec.iterations,
                },
                spec.k,
            )?;
            if m.estimated_bytes <= spec.memory_budget_bytes {
                results.push(m);
            }
        }
    }
    results.sort_by(|a, b| {
        b.recall_at_k
            .total_cmp(&a.recall_at_k)
            .then(a.mean_squared_error.total_cmp(&b.mean_squared_error))
            .then(a.estimated_bytes.cmp(&b.estimated_bytes))
            .then_with(|| {
                serde_json::to_string(&a.quantizer)
                    .unwrap_or_default()
                    .cmp(&serde_json::to_string(&b.quantizer).unwrap_or_default())
            })
    });
    Ok(results)
}

pub fn compare(a: &Metrics, b: &Metrics) -> Ordering {
    b.recall_at_k.total_cmp(&a.recall_at_k)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Dataset {
        Dataset {
            vectors: vec![
                vec![0., 0., 1., 0.],
                vec![1., 0., 0., 1.],
                vec![0., 1., 1., 1.],
                vec![1., 1., 0., 0.],
                vec![0.2, 0.1, 0.8, 0.2],
                vec![0.8, 0.2, 0.2, 0.8],
            ],
            queries: vec![vec![0.1, 0.1, 0.9, 0.1], vec![0.9, 0.9, 0.1, 0.1]],
        }
    }
    #[test]
    fn quantization_metrics_and_precision() {
        let d = fixture();
        let low = evaluate(&d, Quantizer::Scalar { bits: 1 }, 2).unwrap();
        let high = evaluate(&d, Quantizer::Scalar { bits: 8 }, 2).unwrap();
        assert!(high.mean_squared_error <= low.mean_squared_error);
        assert!(high.estimated_bytes > low.estimated_bytes);
        let pq = evaluate(
            &d,
            Quantizer::Product {
                bits: 2,
                subvectors: 2,
                iterations: 8,
            },
            2,
        )
        .unwrap();
        assert!(pq.recall_at_k >= 0.0 && pq.recall_at_k <= 1.0);
    }
    #[test]
    fn scalar_range_handles_finite_f32_extremes() {
        let data = Dataset {
            vectors: vec![vec![f32::MIN], vec![f32::MAX]],
            queries: vec![vec![0.0]],
        };
        let metrics = evaluate(&data, Quantizer::Scalar { bits: 8 }, 1).unwrap();
        assert!(metrics.mean_squared_error.is_finite());
        assert!(metrics.recall_at_k.is_finite());
    }
    #[test]
    fn rejects_bad_dimensions_and_pq_layout() {
        let mut d = fixture();
        d.queries[0].pop();
        assert!(d.validate().is_err());
        let d = fixture();
        assert!(evaluate(
            &d,
            Quantizer::Product {
                bits: 2,
                subvectors: 3,
                iterations: 1
            },
            1
        )
        .is_err());
    }
    #[test]
    fn sweep_is_deterministic() {
        let d = fixture();
        let s = Sweep {
            memory_budget_bytes: 1000,
            k: 2,
            scalar_bits: vec![1, 4, 8],
            product_bits: vec![1, 2],
            subvectors: vec![1, 2, 4],
            iterations: 4,
        };
        assert_eq!(
            serde_json::to_string(&sweep(&d, &s).unwrap()).unwrap(),
            serde_json::to_string(&sweep(&d, &s).unwrap()).unwrap()
        );
    }
}
