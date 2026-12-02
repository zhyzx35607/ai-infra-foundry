use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_DIMENSIONS: usize = 4096;
pub const MAX_POPULATION: usize = 10_000;
pub const MAX_INPUT_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_NEIGHBORHOOD_SAMPLE: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VectorRecord {
    pub id: String,
    pub vector: Vec<f64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Thresholds {
    pub mean_shift: f64,
    pub variance_shift: f64,
    pub norm_shift: f64,
    pub neighborhood_delta: f64,
}
impl Default for Thresholds {
    fn default() -> Self {
        Self {
            mean_shift: 0.25,
            variance_shift: 0.5,
            norm_shift: 0.15,
            neighborhood_delta: 0.2,
        }
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct DimensionDrift {
    pub dimension: usize,
    pub reference_mean: f64,
    pub current_mean: f64,
    pub mean_shift: f64,
    pub reference_variance: f64,
    pub current_variance: f64,
    pub variance_shift: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub metric: String,
    pub value: f64,
    pub threshold: f64,
    pub affected_dimensions: Vec<usize>,
    pub retrieval_risk: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Analysis {
    pub reference_count: usize,
    pub current_count: usize,
    pub dimensions: usize,
    pub dimension_drift: Vec<DimensionDrift>,
    pub norm_distribution: NormComparison,
    pub neighborhood_stability: NeighborhoodComparison,
    pub findings: Vec<Finding>,
}
#[derive(Clone, Debug, Serialize)]
pub struct NormComparison {
    pub reference_mean: f64,
    pub current_mean: f64,
    pub mean_relative_shift: f64,
    pub wasserstein_1: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct NeighborhoodComparison {
    pub sampled_ids: usize,
    pub k: usize,
    pub mean_overlap: Option<f64>,
    pub instability: Option<f64>,
}
#[derive(Debug)]
pub struct AnalyzerError(pub String);
impl std::fmt::Display for AnalyzerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AnalyzerError {}

pub fn read_jsonl<R: BufRead>(mut reader: R) -> Result<Vec<VectorRecord>, AnalyzerError> {
    let mut records = Vec::new();
    let mut dimension = None;
    let mut ids = BTreeSet::new();
    let mut line_index = 0;
    loop {
        let mut bytes = Vec::new();
        let mut complete = false;
        while !complete {
            let available = reader
                .fill_buf()
                .map_err(|e| AnalyzerError(format!("input read failed: {e}")))?;
            if available.is_empty() {
                break;
            }
            let take = available
                .iter()
                .position(|b| *b == b'\n')
                .map_or(available.len(), |i| i + 1);
            if bytes.len() + take > MAX_LINE_BYTES + 1 {
                return Err(AnalyzerError(format!(
                    "line {} exceeds {} bytes",
                    line_index + 1,
                    MAX_LINE_BYTES
                )));
            }
            complete = available[take - 1] == b'\n';
            bytes.extend_from_slice(&available[..take]);
            reader.consume(take);
        }
        if bytes.is_empty() {
            break;
        }
        line_index += 1;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        if bytes.len() > MAX_LINE_BYTES {
            return Err(AnalyzerError(format!(
                "line {} exceeds {} bytes",
                line_index, MAX_LINE_BYTES
            )));
        }
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let record: VectorRecord = serde_json::from_slice(&bytes)
            .map_err(|e| AnalyzerError(format!("line {}: {e}", line_index)))?;
        if record.id.is_empty() || record.id.len() > 256 || !ids.insert(record.id.clone()) {
            return Err(AnalyzerError(format!(
                "line {} has empty, oversized, or duplicate id",
                line_index
            )));
        }
        if record.vector.is_empty() || record.vector.len() > MAX_DIMENSIONS {
            return Err(AnalyzerError(format!(
                "line {} dimension must be 1..={MAX_DIMENSIONS}",
                line_index
            )));
        }
        if dimension.is_some_and(|d| d != record.vector.len()) {
            return Err(AnalyzerError(format!(
                "line {} dimension mismatch",
                line_index
            )));
        }
        dimension = Some(record.vector.len());
        if record
            .vector
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 1e100)
        {
            return Err(AnalyzerError(format!(
                "line {} contains a non-finite or out-of-range value",
                line_index
            )));
        }
        records.push(record);
        if records.len() > MAX_POPULATION {
            return Err(AnalyzerError(format!(
                "population exceeds {MAX_POPULATION}"
            )));
        }
        if !complete {
            break;
        }
    }
    if records.is_empty() {
        return Err(AnalyzerError("population is empty".into()));
    }
    Ok(records)
}

fn moments(records: &[VectorRecord], dim: usize) -> (f64, f64) {
    let mean = records.iter().map(|r| r.vector[dim]).sum::<f64>() / records.len() as f64;
    let variance = records
        .iter()
        .map(|r| (r.vector[dim] - mean).powi(2))
        .sum::<f64>()
        / records.len() as f64;
    (mean, variance)
}
fn norms(records: &[VectorRecord]) -> Vec<f64> {
    records
        .iter()
        .map(|r| r.vector.iter().map(|v| v * v).sum::<f64>().sqrt())
        .collect()
}
fn average(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}
fn relative_difference(a: f64, b: f64) -> f64 {
    (b - a).abs() / a.abs().max(1e-12)
}
fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let dot = a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let na = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let nb = b.iter().map(|x| x * x).sum::<f64>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}
fn neighbors(rows: &[VectorRecord], index: usize, sample: &[usize], k: usize) -> BTreeSet<usize> {
    let mut ranked: Vec<_> = sample
        .iter()
        .copied()
        .filter(|&j| j != index)
        .map(|j| (j, cosine(&rows[index].vector, &rows[j].vector)))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.into_iter().take(k).map(|(j, _)| j).collect()
}
fn neighborhood(reference: &[VectorRecord], current: &[VectorRecord]) -> NeighborhoodComparison {
    let current_by_id: BTreeMap<_, _> = current.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut shared: Vec<_> = reference
        .iter()
        .filter_map(|r| current_by_id.get(r.id.as_str()).map(|c| (r, *c)))
        .collect();
    shared.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    shared.truncate(MAX_NEIGHBORHOOD_SAMPLE);
    let n = shared.len();
    if n < 3 {
        return NeighborhoodComparison {
            sampled_ids: n,
            k: 0,
            mean_overlap: None,
            instability: None,
        };
    }
    let refs: Vec<_> = shared.iter().map(|(r, _)| (*r).clone()).collect();
    let curs: Vec<_> = shared.iter().map(|(_, c)| (*c).clone()).collect();
    let k = 10.min(n - 1);
    let indices: Vec<_> = (0..n).collect();
    let overlap = (0..n)
        .map(|i| {
            let a = neighbors(&refs, i, &indices, k);
            let b = neighbors(&curs, i, &indices, k);
            a.intersection(&b).count() as f64 / k as f64
        })
        .collect::<Vec<_>>();
    let mean_overlap = average(&overlap);
    NeighborhoodComparison {
        sampled_ids: n,
        k,
        mean_overlap: Some(mean_overlap),
        instability: Some(1.0 - mean_overlap),
    }
}
fn wasserstein(a: &[f64], b: &[f64]) -> f64 {
    let mut a = a.to_vec();
    let mut b = b.to_vec();
    a.sort_by(f64::total_cmp);
    b.sort_by(f64::total_cmp);
    let steps = a.len().max(b.len());
    (0..steps)
        .map(|i| {
            let ai = a[(i * a.len() / steps).min(a.len() - 1)];
            let bi = b[(i * b.len() / steps).min(b.len() - 1)];
            (ai - bi).abs()
        })
        .sum::<f64>()
        / steps as f64
}
pub fn analyze(
    reference: &[VectorRecord],
    current: &[VectorRecord],
    thresholds: &Thresholds,
) -> Result<Analysis, AnalyzerError> {
    validate_population(reference)?;
    validate_population(current)?;
    if reference[0].vector.len() != current[0].vector.len() {
        return Err(AnalyzerError(
            "reference and current dimensions differ".into(),
        ));
    }
    if [
        thresholds.mean_shift,
        thresholds.variance_shift,
        thresholds.norm_shift,
        thresholds.neighborhood_delta,
    ]
    .iter()
    .any(|v| !v.is_finite() || *v < 0.0)
    {
        return Err(AnalyzerError(
            "thresholds must be finite and non-negative".into(),
        ));
    }
    let dimensions = reference[0].vector.len();
    let mut dimension_drift = Vec::with_capacity(dimensions);
    for dim in 0..dimensions {
        let (rm, rv) = moments(reference, dim);
        let (cm, cv) = moments(current, dim);
        dimension_drift.push(DimensionDrift {
            dimension: dim,
            reference_mean: rm,
            current_mean: cm,
            mean_shift: (cm - rm).abs() / rv.sqrt().max(1e-6),
            reference_variance: rv,
            current_variance: cv,
            variance_shift: relative_difference(rv, cv),
        });
    }
    let rn = norms(reference);
    let cn = norms(current);
    let ref_norm_mean = average(&rn);
    let cur_norm_mean = average(&cn);
    let norm_comparison = NormComparison {
        reference_mean: ref_norm_mean,
        current_mean: cur_norm_mean,
        mean_relative_shift: relative_difference(ref_norm_mean, cur_norm_mean),
        wasserstein_1: wasserstein(&rn, &cn),
    };
    let neighborhood_stability = neighborhood(reference, current);
    let mut findings = Vec::new();
    let mean_dims: Vec<_> = dimension_drift
        .iter()
        .filter(|d| d.mean_shift > thresholds.mean_shift)
        .map(|d| d.dimension)
        .collect();
    if !mean_dims.is_empty() {
        findings.push(Finding { metric: "dimension_mean_shift".into(), value: dimension_drift.iter().map(|d| d.mean_shift).fold(0.0, f64::max), threshold: thresholds.mean_shift, affected_dimensions: mean_dims, retrieval_risk: "Coordinate offsets can rotate or translate query and corpus vectors, changing nearest-neighbor rankings.".into() });
    }
    let variance_dims: Vec<_> = dimension_drift
        .iter()
        .filter(|d| d.variance_shift > thresholds.variance_shift)
        .map(|d| d.dimension)
        .collect();
    if !variance_dims.is_empty() {
        findings.push(Finding { metric: "dimension_variance_shift".into(), value: dimension_drift.iter().map(|d| d.variance_shift).fold(0.0, f64::max), threshold: thresholds.variance_shift, affected_dimensions: variance_dims, retrieval_risk: "Changed coordinate spread can overweight or suppress embedding directions during similarity search.".into() });
    }
    if norm_comparison.mean_relative_shift > thresholds.norm_shift {
        findings.push(Finding { metric: "norm_distribution_shift".into(), value: norm_comparison.mean_relative_shift, threshold: thresholds.norm_shift, affected_dimensions: Vec::new(), retrieval_risk: "Norm changes can alter dot-product scores and indicate inconsistent embedding scale.".into() });
    }
    if let Some(instability) = neighborhood_stability
        .instability
        .filter(|v| *v > thresholds.neighborhood_delta)
    {
        findings.push(Finding { metric: "cosine_neighborhood_instability".into(), value: instability, threshold: thresholds.neighborhood_delta, affected_dimensions: Vec::new(), retrieval_risk: "Shared items have different cosine neighbors, directly indicating potentially changed retrieval rankings.".into() });
    }
    findings.sort_by(|a, b| {
        (b.value / b.threshold.max(1e-12))
            .total_cmp(&(a.value / a.threshold.max(1e-12)))
            .then_with(|| a.metric.cmp(&b.metric))
    });
    Ok(Analysis {
        reference_count: reference.len(),
        current_count: current.len(),
        dimensions,
        dimension_drift,
        norm_distribution: norm_comparison,
        neighborhood_stability,
        findings,
    })
}
fn validate_population(rows: &[VectorRecord]) -> Result<(), AnalyzerError> {
    if rows.is_empty() || rows.len() > MAX_POPULATION {
        return Err(AnalyzerError("population count out of bounds".into()));
    }
    let dim = rows[0].vector.len();
    if dim == 0 || dim > MAX_DIMENSIONS {
        return Err(AnalyzerError("dimension out of bounds".into()));
    }
    let mut ids = BTreeSet::new();
    for row in rows {
        if row.id.is_empty()
            || !ids.insert(&row.id)
            || row.vector.len() != dim
            || row.vector.iter().any(|v| !v.is_finite() || v.abs() > 1e100)
        {
            return Err(AnalyzerError(
                "population contains duplicate ids, inconsistent dimensions, or non-finite values"
                    .into(),
            ));
        }
    }
    Ok(())
}

pub fn read_bounded<R: Read>(reader: R) -> Result<Vec<VectorRecord>, AnalyzerError> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| AnalyzerError(e.to_string()))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(AnalyzerError("input exceeds total byte limit".into()));
    }
    read_jsonl(std::io::Cursor::new(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_population_is_quiet_and_mean_shift_is_ranked() {
        let reference: Vec<_> = (0..12)
            .map(|i| VectorRecord {
                id: format!("v{i}"),
                vector: vec![i as f64, (i * i % 7) as f64, (i % 3) as f64],
            })
            .collect();
        let thresholds = Thresholds::default();
        assert!(analyze(&reference, &reference, &thresholds)
            .unwrap()
            .findings
            .is_empty());
        let shifted: Vec<_> = reference
            .iter()
            .map(|row| VectorRecord {
                id: row.id.clone(),
                vector: vec![row.vector[0] + 4.0, row.vector[1], row.vector[2]],
            })
            .collect();
        let result = analyze(&reference, &shifted, &thresholds).unwrap();
        assert!(result
            .findings
            .iter()
            .any(|f| f.metric == "dimension_mean_shift" && f.affected_dimensions == vec![0]));
    }
    #[test]
    fn rejects_malformed_dimensions_and_oversized_lines() {
        assert!(
            read_jsonl(&b"{\"id\":\"x\",\"vector\":[1]}\n{\"id\":\"y\",\"vector\":[1,2]}"[..])
                .is_err()
        );
        assert!(read_jsonl(&vec![b'a'; MAX_LINE_BYTES + 1][..]).is_err());
    }
}
