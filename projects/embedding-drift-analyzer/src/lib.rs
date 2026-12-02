use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_DIMENSIONS: usize = 4096;
pub const MAX_POPULATION: usize = 100_000;
pub const MAX_INPUT_BYTES: usize = 2 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VectorRecord {
    pub id: String,
    pub vector: Vec<f64>,
    #[serde(default)]
    pub cohort: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Thresholds {
    pub centroid_shift: f64,
    pub norm_shift: f64,
    pub projection_distance: f64,
}
impl Default for Thresholds {
    fn default() -> Self {
        Self {
            centroid_shift: 0.25,
            norm_shift: 0.15,
            projection_distance: 0.25,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PopulationSummary {
    pub count: usize,
    pub centroid: Vec<f64>,
    pub mean_norm: f64,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct DriftSummary {
    pub centroid_displacement: f64,
    pub normalized_centroid_displacement: f64,
    pub mean_norm_shift: f64,
    pub projection_distance: f64,
    pub classification: String,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct CohortSummary {
    pub cohort: String,
    pub reference_count: usize,
    pub current_count: usize,
    pub drift: DriftSummary,
    pub confidence_warning: Option<String>,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Analysis {
    pub reference: PopulationSummary,
    pub current: PopulationSummary,
    pub dimensions: usize,
    pub thresholds: Thresholds,
    pub methodology: String,
    pub seed: u64,
    pub projection_count: usize,
    pub drift: DriftSummary,
    pub cohorts: Vec<CohortSummary>,
    pub evidence: EvidenceCounts,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct EvidenceCounts {
    pub reference_vectors: usize,
    pub current_vectors: usize,
    pub shared_cohort_labels: usize,
    pub projection_estimates: usize,
}
#[derive(Debug)]
pub struct AnalyzerError(pub String);
impl std::fmt::Display for AnalyzerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AnalyzerError {}

/// Reads validated JSONL records incrementally. Memory is bounded by the caller's
/// consumer; `read_jsonl` is the convenience collecting mode for small populations.
pub fn for_each_jsonl<R: BufRead, F: FnMut(VectorRecord) -> Result<(), AnalyzerError>>(
    mut reader: R,
    mut consume: F,
) -> Result<(usize, usize), AnalyzerError> {
    let mut dimension = None;
    let mut ids = BTreeSet::new();
    let mut line_index = 0usize;
    let mut count = 0usize;
    let mut total_bytes = 0usize;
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
                    "line {} exceeds {MAX_LINE_BYTES} bytes",
                    line_index + 1
                )));
            }
            complete = available[take - 1] == b'\n';
            bytes.extend_from_slice(&available[..take]);
            reader.consume(take);
        }
        if bytes.is_empty() {
            break;
        }
        total_bytes = total_bytes
            .checked_add(bytes.len())
            .ok_or_else(|| AnalyzerError("input byte count overflow".into()))?;
        if total_bytes > MAX_INPUT_BYTES {
            return Err(AnalyzerError("input exceeds total byte limit".into()));
        }
        line_index += 1;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        if bytes.len() > MAX_LINE_BYTES {
            return Err(AnalyzerError(format!(
                "line {line_index} exceeds {MAX_LINE_BYTES} bytes"
            )));
        }
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let record: VectorRecord = serde_json::from_slice(&bytes)
            .map_err(|e| AnalyzerError(format!("line {line_index}: {e}")))?;
        if record.id.is_empty() || record.id.len() > 256 || !ids.insert(record.id.clone()) {
            return Err(AnalyzerError(format!(
                "line {line_index} has empty, oversized, or duplicate id"
            )));
        }
        if record.vector.is_empty() || record.vector.len() > MAX_DIMENSIONS {
            return Err(AnalyzerError(format!(
                "line {line_index} dimension must be 1..={MAX_DIMENSIONS}"
            )));
        }
        if dimension.is_some_and(|d| d != record.vector.len()) {
            return Err(AnalyzerError(format!(
                "line {line_index} dimension mismatch"
            )));
        }
        dimension = Some(record.vector.len());
        if record
            .vector
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 1e100)
        {
            return Err(AnalyzerError(format!(
                "line {line_index} contains a non-finite or out-of-range value"
            )));
        }
        if record
            .cohort
            .as_ref()
            .is_some_and(|c| c.is_empty() || c.len() > 256)
        {
            return Err(AnalyzerError(format!(
                "line {line_index} cohort label is empty or oversized"
            )));
        }
        count += 1;
        if count > MAX_POPULATION {
            return Err(AnalyzerError(format!(
                "population exceeds {MAX_POPULATION}"
            )));
        }
        consume(record)?;
        if !complete {
            break;
        }
    }
    if count == 0 {
        return Err(AnalyzerError("population is empty".into()));
    }
    Ok((count, dimension.unwrap()))
}

pub fn read_jsonl<R: BufRead>(reader: R) -> Result<Vec<VectorRecord>, AnalyzerError> {
    let mut records = Vec::new();
    for_each_jsonl(reader, |record| {
        records.push(record);
        Ok(())
    })?;
    Ok(records)
}
pub fn read_bounded<R: Read>(reader: R) -> Result<Vec<VectorRecord>, AnalyzerError> {
    read_jsonl(std::io::BufReader::new(reader))
}

fn summary(records: &[VectorRecord], dimensions: usize) -> PopulationSummary {
    let mut centroid = vec![0.0; dimensions];
    let mut norm_sum = 0.0;
    for record in records {
        for (sum, value) in centroid.iter_mut().zip(&record.vector) {
            *sum += *value / records.len() as f64;
        }
        norm_sum += record.vector.iter().map(|v| v * v).sum::<f64>().sqrt() / records.len() as f64;
    }
    PopulationSummary {
        count: records.len(),
        centroid,
        mean_norm: norm_sum,
    }
}
fn norm(values: &[f64]) -> f64 {
    values.iter().map(|v| v * v).sum::<f64>().sqrt()
}
fn relative(a: f64, b: f64) -> f64 {
    (b - a).abs() / a.abs().max(1e-12)
}
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}
fn projection_estimate(
    reference: &[VectorRecord],
    current: &[VectorRecord],
    dims: usize,
    seed: u64,
    count: usize,
) -> f64 {
    let mut state = seed;
    let scale = (dims as f64).sqrt();
    let mut distances = 0.0;
    for _ in 0..count {
        let direction: Vec<f64> = (0..dims)
            .map(|_| {
                if splitmix64(&mut state) & 1 == 0 {
                    -1.0 / scale
                } else {
                    1.0 / scale
                }
            })
            .collect();
        let means = |rows: &[VectorRecord]| {
            rows.iter()
                .map(|r| {
                    r.vector
                        .iter()
                        .zip(&direction)
                        .map(|(x, p)| x * p)
                        .sum::<f64>()
                })
                .sum::<f64>()
                / rows.len() as f64
        };
        distances += (means(reference) - means(current)).abs();
    }
    distances / count as f64
}
fn drift(
    reference: &[VectorRecord],
    current: &[VectorRecord],
    dimensions: usize,
    thresholds: &Thresholds,
    seed: u64,
    projections: usize,
) -> DriftSummary {
    let a = summary(reference, dimensions);
    let b = summary(current, dimensions);
    let displacement = norm(
        &a.centroid
            .iter()
            .zip(&b.centroid)
            .map(|(x, y)| x - y)
            .collect::<Vec<_>>(),
    );
    let normalized = displacement / (norm(&a.centroid).max(1e-6));
    let norm_shift = relative(a.mean_norm, b.mean_norm);
    let projected = projection_estimate(reference, current, dimensions, seed, projections);
    let classification = if normalized > thresholds.centroid_shift
        || norm_shift > thresholds.norm_shift
        || projected > thresholds.projection_distance
    {
        "drift_detected"
    } else {
        "within_thresholds"
    };
    DriftSummary {
        centroid_displacement: displacement,
        normalized_centroid_displacement: normalized,
        mean_norm_shift: norm_shift,
        projection_distance: projected,
        classification: classification.into(),
    }
}
pub fn analyze(
    reference: &[VectorRecord],
    current: &[VectorRecord],
    thresholds: &Thresholds,
    seed: u64,
    projections: usize,
) -> Result<Analysis, AnalyzerError> {
    validate(reference)?;
    validate(current)?;
    if reference[0].vector.len() != current[0].vector.len() {
        return Err(AnalyzerError(
            "reference and current dimensions differ".into(),
        ));
    }
    if projections == 0 || projections > 4096 {
        return Err(AnalyzerError("projection count must be 1..=4096".into()));
    }
    if [
        thresholds.centroid_shift,
        thresholds.norm_shift,
        thresholds.projection_distance,
    ]
    .iter()
    .any(|x| !x.is_finite() || *x < 0.0)
    {
        return Err(AnalyzerError(
            "thresholds must be finite and non-negative".into(),
        ));
    }
    let dimensions = reference[0].vector.len();
    let global = drift(
        reference,
        current,
        dimensions,
        thresholds,
        seed,
        projections,
    );
    let ref_summary = summary(reference, dimensions);
    let cur_summary = summary(current, dimensions);
    let mut rcohorts: BTreeMap<String, Vec<VectorRecord>> = BTreeMap::new();
    let mut ccohorts: BTreeMap<String, Vec<VectorRecord>> = BTreeMap::new();
    for row in reference {
        if let Some(label) = &row.cohort {
            rcohorts.entry(label.clone()).or_default().push(row.clone());
        }
    }
    for row in current {
        if let Some(label) = &row.cohort {
            ccohorts.entry(label.clone()).or_default().push(row.clone());
        }
    }
    let labels: BTreeSet<_> = rcohorts.keys().chain(ccohorts.keys()).cloned().collect();
    let cohorts = labels
        .into_iter()
        .map(|label| {
            let empty = Vec::new();
            let a = rcohorts.get(&label).unwrap_or(&empty);
            let b = ccohorts.get(&label).unwrap_or(&empty);
            let confidence_warning = if a.len() < 30 || b.len() < 30 {
                Some("low sample count: at least 30 vectors per population are recommended".into())
            } else {
                None
            };
            CohortSummary {
                cohort: label,
                reference_count: a.len(),
                current_count: b.len(),
                drift: drift(a, b, dimensions, thresholds, seed, projections),
                confidence_warning,
            }
        })
        .collect::<Vec<_>>();
    Ok(Analysis {
        reference: ref_summary, current: cur_summary, dimensions, thresholds: thresholds.clone(),
        methodology: "Exact Euclidean centroid displacement and mean L2 norm shift; average absolute difference of seeded Rademacher projections of population means. Projections estimate centroid displacement and do not test full distribution shape or retrieval rankings.".into(),
        seed, projection_count: projections, drift: global, evidence: EvidenceCounts { reference_vectors: reference.len(), current_vectors: current.len(), shared_cohort_labels: cohorts.len(), projection_estimates: projections }, cohorts,
    })
}
fn validate(rows: &[VectorRecord]) -> Result<(), AnalyzerError> {
    if rows.is_empty() || rows.len() > MAX_POPULATION {
        return Err(AnalyzerError("population count out of bounds".into()));
    }
    let dim = rows[0].vector.len();
    if dim == 0 || dim > MAX_DIMENSIONS {
        return Err(AnalyzerError("dimension out of bounds".into()));
    }
    for row in rows {
        if row.id.is_empty()
            || row.vector.len() != dim
            || row.vector.iter().any(|v| !v.is_finite() || v.abs() > 1e100)
        {
            return Err(AnalyzerError(
                "population contains invalid ids, inconsistent dimensions, or non-finite values"
                    .into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows(offset: f64, cohort: &str) -> Vec<VectorRecord> {
        (0..40)
            .map(|i| VectorRecord {
                id: format!("v{i}"),
                vector: vec![i as f64 / 10.0 + offset, (i % 5) as f64],
                cohort: Some(cohort.into()),
            })
            .collect()
    }
    #[test]
    fn identical_shifted_malformed_and_cohort_skew_are_distinguished() {
        let base = rows(0.0, "a");
        let same = analyze(&base, &base, &Thresholds::default(), 17, 32).unwrap();
        assert_eq!(same.drift.classification, "within_thresholds");
        assert_eq!(
            same,
            analyze(&base, &base, &Thresholds::default(), 17, 32).unwrap()
        );
        let shifted = rows(2.0, "a");
        assert_eq!(
            analyze(&base, &shifted, &Thresholds::default(), 17, 32)
                .unwrap()
                .drift
                .classification,
            "drift_detected"
        );
        assert!(read_jsonl(&b"{\"id\":\"x\",\"vector\":[NaN]}"[..]).is_err());
        let mut skewed = rows(0.0, "a");
        skewed.extend(rows(2.0, "b"));
        let report = analyze(&base, &skewed, &Thresholds::default(), 17, 32).unwrap();
        assert_eq!(report.drift.classification, "drift_detected");
        assert_eq!(
            report
                .cohorts
                .iter()
                .find(|c| c.cohort == "a")
                .unwrap()
                .drift
                .classification,
            "within_thresholds"
        );
        assert_eq!(
            report
                .cohorts
                .iter()
                .find(|c| c.cohort == "b")
                .unwrap()
                .reference_count,
            0
        );
    }
}
