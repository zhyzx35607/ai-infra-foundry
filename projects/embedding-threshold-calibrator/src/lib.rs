use serde::{Deserialize, Serialize};
use std::io::BufRead;

pub const MAX_LINE_BYTES: usize = 1_048_576;
pub const MAX_ROWS: usize = 1_000_000;
pub const MAX_SEGMENT_BYTES: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PairScore {
    pub score: f64,
    pub label: bool,
    #[serde(default)]
    pub segment: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Counts {
    pub true_positive: usize,
    pub false_positive: usize,
    pub false_negative: usize,
    pub true_negative: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
    pub counts: Counts,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Point {
    pub threshold: f64,
    pub metrics: Metrics,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SegmentResult {
    pub best: Point,
    pub rows: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Calibration {
    pub rows: usize,
    pub positives: usize,
    pub negatives: usize,
    pub selected: Point,
    pub curve: Vec<Point>,
    pub segments: std::collections::BTreeMap<String, SegmentResult>,
    pub warnings: Vec<String>,
}

pub fn read_jsonl<R: BufRead>(reader: R, max_rows: usize) -> Result<Vec<PairScore>, String> {
    if max_rows == 0 || max_rows > MAX_ROWS {
        return Err(format!("row limit must be between 1 and {MAX_ROWS}"));
    }
    let mut rows = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| format!("line {}: {error}", index + 1))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(format!("line {} exceeds {MAX_LINE_BYTES} bytes", index + 1));
        }
        if line.trim().is_empty() { continue; }
        if rows.len() == max_rows { return Err(format!("input exceeds row limit {max_rows}")); }
        let row: PairScore = serde_json::from_str(&line).map_err(|error| format!("line {}: {error}", index + 1))?;
        validate_row(&row).map_err(|error| format!("line {}: {error}", index + 1))?;
        rows.push(row);
    }
    if rows.is_empty() { return Err("input contains no labeled pairs".into()); }
    Ok(rows)
}

fn validate_row(row: &PairScore) -> Result<(), String> {
    if !row.score.is_finite() || !(0.0..=1.0).contains(&row.score) {
        return Err("score must be finite and in [0, 1]".into());
    }
    if row.segment.as_ref().is_some_and(|segment| segment.trim().is_empty() || segment.len() > MAX_SEGMENT_BYTES) {
        return Err(format!("segment must be nonempty and at most {MAX_SEGMENT_BYTES} bytes"));
    }
    Ok(())
}

fn metrics(rows: &[PairScore], threshold: f64) -> Metrics {
    let mut counts = Counts { true_positive: 0, false_positive: 0, false_negative: 0, true_negative: 0 };
    for row in rows {
        match (row.score >= threshold, row.label) {
            (true, true) => counts.true_positive += 1,
            (true, false) => counts.false_positive += 1,
            (false, true) => counts.false_negative += 1,
            (false, false) => counts.true_negative += 1,
        }
    }
    let precision = ratio(counts.true_positive, counts.true_positive + counts.false_positive);
    let recall = ratio(counts.true_positive, counts.true_positive + counts.false_negative);
    let f1 = if precision + recall == 0.0 { 0.0 } else { 2.0 * precision * recall / (precision + recall) };
    Metrics { precision, recall, f1, counts }
}

fn ratio(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 { 0.0 } else { numerator as f64 / denominator as f64 }
}

fn best_point(curve: &[Point]) -> Point {
    curve.iter().cloned().max_by(|left, right| {
        left.metrics.f1.total_cmp(&right.metrics.f1)
            .then(left.metrics.precision.total_cmp(&right.metrics.precision))
            .then(left.threshold.total_cmp(&right.threshold))
    }).expect("a nonempty score set creates at least one threshold")
}

fn sweep(rows: &[PairScore]) -> Vec<Point> {
    let mut thresholds: Vec<_> = rows.iter().map(|row| row.score).collect();
    thresholds.sort_by(f64::total_cmp);
    thresholds.dedup_by(|left, right| left.total_cmp(right).is_eq());
    thresholds.into_iter().map(|threshold| Point { threshold, metrics: metrics(rows, threshold) }).collect()
}

pub fn calibrate(rows: &[PairScore]) -> Result<Calibration, String> {
    if rows.is_empty() { return Err("input contains no labeled pairs".into()); }
    for (index, row) in rows.iter().enumerate() {
        validate_row(row).map_err(|error| format!("row {}: {error}", index + 1))?;
    }
    let positives = rows.iter().filter(|row| row.label).count();
    let negatives = rows.len() - positives;
    let curve = sweep(rows);
    let selected = best_point(&curve);
    let mut grouped = std::collections::BTreeMap::<String, Vec<PairScore>>::new();
    for row in rows {
        if let Some(segment) = &row.segment { grouped.entry(segment.clone()).or_default().push(row.clone()); }
    }
    let segments: std::collections::BTreeMap<String, SegmentResult> = grouped.into_iter().map(|(name, group)| {
        let segment_curve = sweep(&group);
        let best = best_point(&segment_curve);
        (name, SegmentResult { best, rows: group.len() })
    }).collect();
    let mut warnings = Vec::new();
    if positives == 0 || negatives == 0 { warnings.push("single_class_data: precision-recall tradeoffs are not fully measurable".into()); }
    if positives > 0 && positives * 20 < rows.len() { warnings.push("class_imbalance: positives are below 5% of rows".into()); }
    if negatives > 0 && negatives * 20 < rows.len() { warnings.push("class_imbalance: negatives are below 5% of rows".into()); }
    if segments.values().any(|segment| segment.rows < 10) { warnings.push("small_segments: at least one segment has fewer than 10 rows".into()); }
    Ok(Calibration { rows: rows.len(), positives, negatives, selected, curve, segments, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn fixture_sweep_selects_known_threshold_and_reports_segments() {
        let rows = read_jsonl(Cursor::new(include_str!("../fixtures/labeled-pairs.jsonl")), MAX_ROWS).unwrap();
        let result = calibrate(&rows).unwrap();
        assert_eq!(result.selected.threshold, 0.8);
        assert_eq!(result.selected.metrics.f1, 1.0);
        assert_eq!(result.selected.metrics.counts.true_positive, 4);
        assert!(result.segments.contains_key("retrieval"));
        assert!(result.segments.contains_key("deduplication"));
    }

    #[test]
    fn ingestion_rejects_out_of_range_scores_and_row_overflow() {
        assert!(read_jsonl(Cursor::new("{\"score\":1.1,\"label\":true}"), 2).is_err());
        let two = "{\"score\":0.5,\"label\":false}\n{\"score\":0.6,\"label\":true}";
        assert!(read_jsonl(Cursor::new(two), 1).is_err());
    }
}
