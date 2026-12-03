use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt};

#[derive(Debug)]
pub enum PlannerError {
    Invalid(String),
    Json(serde_json::Error),
}
impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "{s}"),
            Self::Json(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for PlannerError {}
impl From<serde_json::Error> for PlannerError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
type Result<T> = std::result::Result<T, PlannerError>;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Dataset {
    pub dimension: usize,
    pub corpus: Vec<Vec<f32>>,
    pub queries: Vec<Vec<f32>>,
    pub k: usize,
    #[serde(default)]
    pub corpus_cardinality: Option<u64>,
}
impl Dataset {
    pub fn parse_json(s: &str) -> Result<Self> {
        let d: Self = serde_json::from_str(s)?;
        d.validate()?;
        Ok(d)
    }
    pub fn validate(&self) -> Result<()> {
        if self.dimension == 0 || self.dimension > 65_536 {
            return Err(PlannerError::Invalid(
                "dimension must be in 1..=65536".into(),
            ));
        }
        if self.corpus.is_empty() || self.corpus.len() > 1_000_000 {
            return Err(PlannerError::Invalid(
                "corpus must contain 1..=1000000 vectors".into(),
            ));
        }
        if self.queries.is_empty() || self.queries.len() > 100_000 {
            return Err(PlannerError::Invalid(
                "queries must contain 1..=100000 vectors".into(),
            ));
        }
        if self.k == 0 || self.k > self.corpus.len() {
            return Err(PlannerError::Invalid(
                "k must be in 1..=corpus length".into(),
            ));
        }
        if self
            .corpus_cardinality
            .is_some_and(|n| n < self.corpus.len() as u64)
        {
            return Err(PlannerError::Invalid(
                "corpus_cardinality cannot be smaller than supplied corpus".into(),
            ));
        }
        for (group, vectors) in [("corpus", &self.corpus), ("queries", &self.queries)] {
            for (i, v) in vectors.iter().enumerate() {
                validate_vector(v, self.dimension)
                    .map_err(|e| PlannerError::Invalid(format!("{group}[{i}]: {e}")))?;
            }
        }
        Ok(())
    }
    pub fn cardinality(&self) -> u64 {
        self.corpus_cardinality.unwrap_or(self.corpus.len() as u64)
    }
}
fn validate_vector(v: &[f32], d: usize) -> Result<()> {
    if v.len() != d {
        return Err(PlannerError::Invalid(format!(
            "expected dimension {d}, got {}",
            v.len()
        )));
    }
    if v.iter().any(|x| !x.is_finite()) {
        return Err(PlannerError::Invalid("values must be finite".into()));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Quantizer {
    Scalar { bits: u8 },
    Product { subquantizers: usize, bits: u8 },
}
impl Quantizer {
    pub fn validate(self, dimension: usize) -> Result<()> {
        let bits = match self {
            Self::Scalar { bits } | Self::Product { bits, .. } => bits,
        };
        if !(1..=16).contains(&bits) {
            return Err(PlannerError::Invalid("bits must be in 1..=16".into()));
        }
        if let Self::Product { subquantizers, .. } = self {
            if subquantizers == 0
                || subquantizers > dimension
                || !dimension.is_multiple_of(subquantizers)
            {
                return Err(PlannerError::Invalid(
                    "product subquantizers must divide dimension".into(),
                ));
            }
        }
        Ok(())
    }
    pub fn bytes_per_vector(self, dimension: usize) -> u64 {
        match self {
            Self::Scalar { bits } => (dimension as u64 * u64::from(bits)).div_ceil(8),
            Self::Product {
                subquantizers,
                bits,
            } => (subquantizers as u64 * u64::from(bits)).div_ceil(8),
        }
    }
    pub fn encode(self, x: &[f32]) -> Result<Encoded> {
        self.validate(x.len())?;
        validate_vector(x, x.len())?;
        let levels = (1u32
            << match self {
                Self::Scalar { bits } | Self::Product { bits, .. } => bits,
            })
            - 1;
        let parts = match self {
            Self::Scalar { .. } => x.len(),
            Self::Product { subquantizers, .. } => subquantizers,
        };
        let width = x.len() / parts;
        let mut codes = Vec::with_capacity(x.len());
        let mut recon = Vec::with_capacity(x.len());
        for p in 0..parts {
            let slice = &x[p * width..(p + 1) * width];
            let lo = slice.iter().copied().fold(f32::INFINITY, f32::min);
            let hi = slice.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let step = if hi == lo {
                0.0
            } else {
                (hi - lo) / levels as f32
            };
            for &v in slice {
                let code = if step == 0.0 {
                    0
                } else {
                    (((v - lo) / step).round() as u32).min(levels)
                };
                codes.push(code);
                recon.push(lo + code as f32 * step);
            }
        }
        let mse = x
            .iter()
            .zip(&recon)
            .map(|(a, b)| f64::from(*a - *b).powi(2))
            .sum::<f64>()
            / x.len() as f64;
        Ok(Encoded {
            codes,
            reconstruction: recon,
            mse,
        })
    }
}
#[derive(Clone, Debug)]
pub struct Encoded {
    pub codes: Vec<u32>,
    pub reconstruction: Vec<f32>,
    pub mse: f64,
}
impl Encoded {
    pub fn decode(&self) -> Vec<f32> {
        self.reconstruction.clone()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Evaluation {
    pub quantizer: Quantizer,
    pub bytes_per_vector: u64,
    pub index_bytes: u64,
    pub reconstruction_mse: f64,
    pub recall_at_k: f64,
    pub mean_rank_displacement: f64,
    pub query_count: usize,
    pub k: usize,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Constraints {
    pub max_index_bytes: Option<u64>,
    pub min_recall: Option<f64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Sweep {
    pub results: Vec<Evaluation>,
    pub feasible: Vec<Evaluation>,
}
fn dist(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let z = f64::from(*x) - f64::from(*y);
            z * z
        })
        .sum()
}
fn ranking(q: &[f32], vectors: &[Vec<f32>]) -> Vec<usize> {
    let mut ix: Vec<_> = (0..vectors.len()).collect();
    ix.sort_by(|&a, &b| {
        dist(q, &vectors[a])
            .total_cmp(&dist(q, &vectors[b]))
            .then(a.cmp(&b))
    });
    ix
}
pub fn evaluate(data: &Dataset, quantizer: Quantizer) -> Result<Evaluation> {
    data.validate()?;
    quantizer.validate(data.dimension)?;
    let encoded: Vec<_> = match quantizer {
        Quantizer::Scalar { bits } => {
            let mins: Vec<f32> = (0..data.dimension)
                .map(|j| {
                    data.corpus
                        .iter()
                        .map(|v| v[j])
                        .fold(f32::INFINITY, f32::min)
                })
                .collect();
            let maxs: Vec<f32> = (0..data.dimension)
                .map(|j| {
                    data.corpus
                        .iter()
                        .map(|v| v[j])
                        .fold(f32::NEG_INFINITY, f32::max)
                })
                .collect();
            data.corpus
                .iter()
                .map(|v| encode_scalar(v, bits, &mins, &maxs))
                .collect()
        }
        // Product quantization fits one deterministic vector codebook for each contiguous subspace.
        Quantizer::Product {
            subquantizers,
            bits,
        } => encode_product_corpus(&data.corpus, subquantizers, bits),
    };
    let approx: Vec<_> = encoded.iter().map(|e| e.reconstruction.clone()).collect();
    let mse = encoded.iter().map(|e| e.mse).sum::<f64>() / encoded.len() as f64;
    let mut hits = 0usize;
    let mut displacement = 0f64;
    for q in &data.queries {
        let exact = ranking(q, &data.corpus);
        let got = ranking(q, &approx);
        let exact_top = &exact[..data.k];
        let approx_top = &got[..data.k];
        let set: BTreeSet<_> = exact_top.iter().copied().collect();
        hits += approx_top.iter().filter(|i| set.contains(i)).count();
        for &i in exact_top {
            let a = got.iter().position(|&j| j == i).unwrap_or(got.len());
            let e = exact.iter().position(|&j| j == i).unwrap_or(got.len());
            displacement += (a.abs_diff(e)) as f64;
        }
    }
    let denom = (data.queries.len() * data.k) as f64;
    Ok(Evaluation {
        quantizer,
        bytes_per_vector: quantizer.bytes_per_vector(data.dimension),
        index_bytes: quantizer
            .bytes_per_vector(data.dimension)
            .saturating_mul(data.cardinality()),
        reconstruction_mse: mse,
        recall_at_k: hits as f64 / denom,
        mean_rank_displacement: displacement / denom,
        query_count: data.queries.len(),
        k: data.k,
    })
}
fn encode_scalar(x: &[f32], bits: u8, mins: &[f32], maxs: &[f32]) -> Encoded {
    let levels = ((1u32 << bits) - 1) as f32;
    let reconstruction: Vec<_> = x
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let span = maxs[i] - mins[i];
            if span == 0.0 {
                v
            } else {
                let code = ((v - mins[i]) / span * levels).round() / levels;
                mins[i] + code * span
            }
        })
        .collect();
    finish_encoding(x, reconstruction, bits)
}
fn encode_product_corpus(corpus: &[Vec<f32>], parts: usize, bits: u8) -> Vec<Encoded> {
    let dimension = corpus[0].len();
    let width = dimension / parts;
    let count = (1usize << bits).min(corpus.len());
    let mut codebooks = Vec::with_capacity(parts);
    for part in 0..parts {
        let start = part * width;
        let mut centers: Vec<Vec<f32>> = (0..count)
            .map(|i| corpus[i * corpus.len() / count][start..start + width].to_vec())
            .collect();
        for _ in 0..8 {
            let mut sums = vec![vec![0.0f64; width]; count];
            let mut counts = vec![0usize; count];
            for vector in corpus {
                let sub = &vector[start..start + width];
                let nearest = centers
                    .iter()
                    .enumerate()
                    .min_by(|(ia, a), (ib, b)| {
                        dist(sub, a).total_cmp(&dist(sub, b)).then(ia.cmp(ib))
                    })
                    .map(|(i, _)| i)
                    .unwrap();
                counts[nearest] += 1;
                for j in 0..width {
                    sums[nearest][j] += f64::from(sub[j]);
                }
            }
            for i in 0..count {
                if counts[i] > 0 {
                    for j in 0..width {
                        centers[i][j] = (sums[i][j] / counts[i] as f64) as f32;
                    }
                }
            }
        }
        codebooks.push(centers);
    }
    corpus
        .iter()
        .map(|x| {
            let mut codes = Vec::with_capacity(parts);
            let mut reconstruction = Vec::with_capacity(dimension);
            for (part, centers) in codebooks.iter().enumerate() {
                let start = part * width;
                let sub = &x[start..start + width];
                let index = centers
                    .iter()
                    .enumerate()
                    .min_by(|(ia, a), (ib, b)| {
                        dist(sub, a).total_cmp(&dist(sub, b)).then(ia.cmp(ib))
                    })
                    .map(|(i, _)| i)
                    .unwrap();
                codes.push(index as u32);
                reconstruction.extend_from_slice(&centers[index]);
            }
            let mse = x
                .iter()
                .zip(&reconstruction)
                .map(|(a, b)| f64::from(*a - *b).powi(2))
                .sum::<f64>()
                / dimension as f64;
            Encoded {
                codes,
                reconstruction,
                mse,
            }
        })
        .collect()
}
fn finish_encoding(x: &[f32], reconstruction: Vec<f32>, bits: u8) -> Encoded {
    let levels = ((1u32 << bits) - 1) as f32;
    let codes = x
        .iter()
        .zip(&reconstruction)
        .map(|(a, b)| {
            if *a == *b {
                0
            } else {
                ((*b - *a).abs() * levels).round() as u32
            }
        })
        .collect();
    let mse = x
        .iter()
        .zip(&reconstruction)
        .map(|(a, b)| f64::from(*a - *b).powi(2))
        .sum::<f64>()
        / x.len() as f64;
    Encoded {
        codes,
        reconstruction,
        mse,
    }
}
pub fn sweep(data: &Dataset, candidates: &[Quantizer], constraints: &Constraints) -> Result<Sweep> {
    if constraints
        .min_recall
        .is_some_and(|x| !x.is_finite() || !(0.0..=1.0).contains(&x))
    {
        return Err(PlannerError::Invalid(
            "min_recall must be finite and in [0,1]".into(),
        ));
    }
    let mut results: Vec<_> = candidates
        .iter()
        .copied()
        .map(|q| evaluate(data, q))
        .collect::<Result<_>>()?;
    results.sort_by(|a, b| {
        b.recall_at_k
            .total_cmp(&a.recall_at_k)
            .then(a.index_bytes.cmp(&b.index_bytes))
            .then(a.reconstruction_mse.total_cmp(&b.reconstruction_mse))
            .then(format!("{:?}", a.quantizer).cmp(&format!("{:?}", b.quantizer)))
    });
    let feasible = results
        .iter()
        .filter(|e| {
            constraints
                .max_index_bytes
                .is_none_or(|m| e.index_bytes <= m)
                && constraints.min_recall.is_none_or(|m| e.recall_at_k >= m)
        })
        .cloned()
        .collect();
    Ok(Sweep { results, feasible })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Dataset {
        Dataset {
            dimension: 2,
            corpus: vec![vec![0., 0.], vec![1., 1.], vec![2., 2.], vec![3., 3.]],
            queries: vec![vec![0.1, 0.1], vec![2.8, 2.8]],
            k: 2,
            corpus_cardinality: Some(100),
        }
    }
    #[test]
    fn precision_reduces_error_and_recall_uses_exact_neighbors() {
        let d = sample();
        let a = evaluate(&d, Quantizer::Scalar { bits: 1 }).unwrap();
        let b = evaluate(&d, Quantizer::Scalar { bits: 4 }).unwrap();
        assert!(b.reconstruction_mse <= a.reconstruction_mse);
        assert_eq!(b.recall_at_k, 1.0);
        assert_eq!(b.index_bytes, 100);
    }
    #[test]
    fn rejects_nonfinite_and_bad_product_shapes() {
        let mut d = sample();
        d.queries[0][0] = f32::NAN;
        assert!(d.validate().is_err());
        assert!(Quantizer::Product {
            subquantizers: 3,
            bits: 4
        }
        .validate(2)
        .is_err());
    }
    #[test]
    fn sweep_filters_and_stably_orders_feasible_results() {
        let d = sample();
        let s = sweep(
            &d,
            &[Quantizer::Scalar { bits: 1 }, Quantizer::Scalar { bits: 4 }],
            &Constraints {
                max_index_bytes: Some(100),
                min_recall: Some(1.0),
            },
        )
        .unwrap();
        assert_eq!(s.feasible.len(), 2);
        assert_eq!(s.feasible[0].quantizer, Quantizer::Scalar { bits: 4 });
    }
}
