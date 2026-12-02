use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};

pub const MAX_LINE_BYTES: usize = 1024 * 1024;
pub const MAX_RECORDS: usize = 1_000_000;
pub const MAX_ID_BYTES: usize = 256;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Query {
        query_id: String,
    },
    Document {
        doc_id: String,
    },
    Score {
        query_id: String,
        doc_id: String,
        source: String,
        score: f64,
    },
    Label {
        query_id: String,
        doc_id: String,
        relevant: bool,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct Mapping {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ThresholdMetrics {
    pub threshold: f64,
    pub true_positive: usize,
    pub false_positive: usize,
    pub false_negative: usize,
    pub precision: f64,
    pub recall: f64,
    pub f_score: f64,
    pub false_positive_cost: f64,
    pub total_cost: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct QueryMetrics {
    pub query_id: String,
    pub source: String,
    pub positives: usize,
    pub negatives: usize,
    pub selected: usize,
    pub true_positive: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct SourceReport {
    pub source: String,
    pub method: String,
    pub mapping: Mapping,
    pub diagnostics: Vec<String>,
    pub sweep: Vec<ThresholdMetrics>,
    pub selected: Option<ThresholdMetrics>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub sources: Vec<SourceReport>,
    pub per_query: Vec<QueryMetrics>,
}

#[derive(Clone, Debug)]
pub enum Method {
    Quantile { knots: usize },
    PiecewiseLinear,
}

#[derive(Clone, Debug)]
pub enum Constraint {
    MaximizeF1,
    MinPrecision(f64),
    MinRecall(f64),
    MaxCost(f64),
}

#[derive(Clone, Debug)]
pub struct Options {
    pub method: Method,
    pub constraint: Constraint,
    pub false_positive_cost: f64,
    pub false_negative_cost: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            method: Method::Quantile { knots: 16 },
            constraint: Constraint::MaximizeF1,
            false_positive_cost: 1.0,
            false_negative_cost: 1.0,
        }
    }
}

#[derive(Debug)]
pub struct CalibrationError(String);
impl std::fmt::Display for CalibrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CalibrationError {}
fn invalid<T>(message: &str) -> Result<T, CalibrationError> {
    Err(CalibrationError(message.to_string()))
}

#[derive(Clone, Debug)]
struct Observation {
    query_id: String,
    doc_id: String,
    source: String,
    score: f64,
    relevant: bool,
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_ID_BYTES
}

pub fn read_jsonl<R: BufRead>(mut reader: R) -> Result<Vec<Record>, CalibrationError> {
    let mut records = Vec::new();
    let mut index = 0;
    loop {
        let mut bytes = Vec::new();
        loop {
            let available = reader
                .fill_buf()
                .map_err(|e| CalibrationError(e.to_string()))?;
            if available.is_empty() {
                break;
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let chunk_len = newline.unwrap_or(available.len());
            if bytes.len() + chunk_len > MAX_LINE_BYTES {
                return invalid("JSONL line exceeds 1 MiB");
            }
            bytes.extend_from_slice(&available[..chunk_len]);
            let consumed = chunk_len + usize::from(newline.is_some());
            reader.consume(consumed);
            if newline.is_some() {
                break;
            }
        }
        if bytes.is_empty() {
            let available = reader
                .fill_buf()
                .map_err(|e| CalibrationError(e.to_string()))?;
            if available.is_empty() {
                break;
            }
        }
        index += 1;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            if reader
                .fill_buf()
                .map_err(|e| CalibrationError(e.to_string()))?
                .is_empty()
            {
                break;
            }
            continue;
        }
        if records.len() >= MAX_RECORDS {
            return invalid("record limit exceeded");
        }
        let record = serde_json::from_slice(&bytes)
            .map_err(|e| CalibrationError(format!("line {index}: {e}")))?;
        records.push(record);
    }
    Ok(records)
}

fn gather(records: &[Record]) -> Result<Vec<Observation>, CalibrationError> {
    let mut queries = BTreeSet::new();
    let mut docs = BTreeSet::new();
    let mut scores: BTreeMap<(String, String, String), f64> = BTreeMap::new();
    let mut labels: BTreeMap<(String, String), bool> = BTreeMap::new();
    for record in records {
        match record {
            Record::Query { query_id } => {
                if !valid_id(query_id) || !queries.insert(query_id.clone()) {
                    return invalid("query ids must be unique, non-empty, and at most 256 bytes");
                }
            }
            Record::Document { doc_id } => {
                if !valid_id(doc_id) || !docs.insert(doc_id.clone()) {
                    return invalid(
                        "document ids must be unique, non-empty, and at most 256 bytes",
                    );
                }
            }
            Record::Score {
                query_id,
                doc_id,
                source,
                score,
            } => {
                if !valid_id(query_id)
                    || !valid_id(doc_id)
                    || !valid_id(source)
                    || !score.is_finite()
                {
                    return invalid("scores require valid ids and a finite numeric value");
                }
                if scores
                    .insert((query_id.clone(), doc_id.clone(), source.clone()), *score)
                    .is_some()
                {
                    return invalid("duplicate score record");
                }
            }
            Record::Label {
                query_id,
                doc_id,
                relevant,
            } => {
                if !valid_id(query_id) || !valid_id(doc_id) {
                    return invalid("labels require valid ids");
                }
                if labels
                    .insert((query_id.clone(), doc_id.clone()), *relevant)
                    .is_some()
                {
                    return invalid("duplicate relevance label");
                }
            }
        }
    }
    if queries.is_empty() || docs.is_empty() {
        return invalid("at least one query and document record are required");
    }
    let mut observations = Vec::new();
    for ((query_id, doc_id, source), score) in scores {
        if !queries.contains(&query_id) || !docs.contains(&doc_id) {
            return invalid("score references an undeclared query or document");
        }
        let relevant = labels
            .get(&(query_id.clone(), doc_id.clone()))
            .ok_or_else(|| CalibrationError("every score requires a relevance label".into()))?;
        observations.push(Observation {
            query_id,
            doc_id,
            source,
            score,
            relevant: *relevant,
        });
    }
    if observations.is_empty() {
        return invalid("at least one labeled score is required");
    }
    if labels
        .keys()
        .any(|(q, d)| !queries.contains(q) || !docs.contains(d))
    {
        return invalid("label references an undeclared query or document");
    }
    Ok(observations)
}

fn interpolate(x: f64, xs: &[f64], ys: &[f64]) -> f64 {
    if x <= xs[0] {
        return ys[0];
    }
    if x >= xs[xs.len() - 1] {
        return ys[ys.len() - 1];
    }
    let upper = xs.partition_point(|v| *v < x);
    let lower = upper - 1;
    if xs[upper] == xs[lower] {
        return ys[upper];
    }
    ys[lower] + (x - xs[lower]) / (xs[upper] - xs[lower]) * (ys[upper] - ys[lower])
}

fn quantile_mapping(rows: &[Observation], knots: usize) -> Mapping {
    let mut values: Vec<_> = rows.iter().map(|r| r.score).collect();
    values.sort_by(f64::total_cmp);
    values.dedup_by(|a, b| a.total_cmp(b).is_eq());
    let count = knots.max(2).min(values.len());
    let mut x = Vec::new();
    for i in 0..count {
        let index = i * (values.len() - 1) / (count - 1);
        if x.last().is_none_or(|v: &f64| *v != values[index]) {
            x.push(values[index]);
        }
    }
    let n = rows.len() as f64;
    let y = x
        .iter()
        .map(|value| rows.iter().filter(|r| r.score <= *value).count() as f64 / n)
        .collect();
    Mapping { x, y }
}

fn isotonic_mapping(rows: &[Observation]) -> Mapping {
    let mut sorted: Vec<_> = rows.iter().map(|r| (r.score, r.relevant)).collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut blocks: Vec<(f64, f64, usize)> = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let value = sorted[i].0;
        let mut positives = 0usize;
        let mut count = 0usize;
        while i < sorted.len() && sorted[i].0 == value {
            positives += usize::from(sorted[i].1);
            count += 1;
            i += 1;
        }
        blocks.push((value, positives as f64, count));
        while blocks.len() >= 2 {
            let n = blocks.len();
            let left = blocks[n - 2].1 / blocks[n - 2].2 as f64;
            let right = blocks[n - 1].1 / blocks[n - 1].2 as f64;
            if left <= right {
                break;
            }
            let b = blocks.pop().unwrap();
            let a = blocks.pop().unwrap();
            blocks.push((a.0, a.1 + b.1, a.2 + b.2));
        }
    }
    let mut x = Vec::new();
    let mut y = Vec::new();
    for (value, positives, count) in blocks {
        x.push(value);
        y.push(positives / count as f64);
    }
    if x.len() == 1 {
        x.push(x[0]);
        y.push(y[0]);
    }
    Mapping { x, y }
}

fn metrics(rows: &[Observation], threshold: f64, fp_cost: f64, fn_cost: f64) -> ThresholdMetrics {
    let mut tp = 0;
    let mut fp = 0;
    let mut fn_count = 0;
    for row in rows {
        if row.score >= threshold {
            if row.relevant {
                tp += 1;
            } else {
                fp += 1;
            }
        } else if row.relevant {
            fn_count += 1;
        }
    }
    let precision = if tp + fp == 0 {
        0.0
    } else {
        tp as f64 / (tp + fp) as f64
    };
    let recall = if tp + fn_count == 0 {
        0.0
    } else {
        tp as f64 / (tp + fn_count) as f64
    };
    let f_score = if precision + recall == 0.0 {
        0.0
    } else {
        2.0 * precision * recall / (precision + recall)
    };
    ThresholdMetrics {
        threshold,
        true_positive: tp,
        false_positive: fp,
        false_negative: fn_count,
        precision,
        recall,
        f_score,
        false_positive_cost: fp as f64 * fp_cost,
        total_cost: fp as f64 * fp_cost + fn_count as f64 * fn_cost,
    }
}

pub fn calibrate(records: &[Record], options: &Options) -> Result<Report, CalibrationError> {
    if !options.false_positive_cost.is_finite()
        || options.false_positive_cost < 0.0
        || !options.false_negative_cost.is_finite()
        || options.false_negative_cost < 0.0
    {
        return invalid("costs must be finite and non-negative");
    }
    match options.constraint {
        Constraint::MinPrecision(v) | Constraint::MinRecall(v)
            if !v.is_finite() || !(0.0..=1.0).contains(&v) =>
        {
            return invalid("precision and recall constraints must be in [0, 1]")
        }
        Constraint::MaxCost(v) if !v.is_finite() || v < 0.0 => {
            return invalid("cost limit must be finite and non-negative")
        }
        _ => (),
    }
    let observations = gather(records)?;
    let mut grouped: BTreeMap<String, Vec<Observation>> = BTreeMap::new();
    for row in observations {
        grouped.entry(row.source.clone()).or_default().push(row);
    }
    let mut sources = Vec::new();
    let mut per_query = Vec::new();
    for (source, rows) in grouped {
        let positives = rows.iter().filter(|r| r.relevant).count();
        let negatives = rows.len() - positives;
        let mut diagnostics = Vec::new();
        if positives == 0 {
            diagnostics.push("no_positive_labels".into());
        }
        if negatives == 0 {
            diagnostics.push("no_negative_labels".into());
        }
        if rows.iter().all(|r| r.score == rows[0].score) {
            diagnostics.push("constant_scores".into());
        }
        let mapping = match options.method {
            Method::Quantile { knots } => quantile_mapping(&rows, knots),
            Method::PiecewiseLinear => isotonic_mapping(&rows),
        };
        let mut calibrated: Vec<_> = rows
            .iter()
            .map(|r| Observation {
                score: interpolate(r.score, &mapping.x, &mapping.y),
                ..r.clone()
            })
            .collect();
        calibrated.sort_by(|a, b| {
            a.query_id
                .cmp(&b.query_id)
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        let mut thresholds: Vec<_> = calibrated.iter().map(|r| r.score).collect();
        thresholds.sort_by(f64::total_cmp);
        thresholds.dedup_by(|a, b| a.total_cmp(b).is_eq());
        let mut sweep: Vec<_> = thresholds
            .iter()
            .map(|t| {
                metrics(
                    &calibrated,
                    *t,
                    options.false_positive_cost,
                    options.false_negative_cost,
                )
            })
            .collect();
        let no_selection_threshold = f64::from_bits(1.0_f64.to_bits() + 1);
        sweep.push(metrics(
            &calibrated,
            no_selection_threshold,
            options.false_positive_cost,
            options.false_negative_cost,
        ));
        let selected = sweep
            .iter()
            .filter(|m| match options.constraint {
                Constraint::MaximizeF1 => true,
                Constraint::MinPrecision(v) => m.precision >= v,
                Constraint::MinRecall(v) => m.recall >= v,
                Constraint::MaxCost(v) => m.total_cost <= v,
            })
            .max_by(|a, b| {
                let primary = match options.constraint {
                    Constraint::MaximizeF1 => a.f_score.total_cmp(&b.f_score),
                    Constraint::MinPrecision(_) => a.recall.total_cmp(&b.recall),
                    Constraint::MinRecall(_) => a.precision.total_cmp(&b.precision),
                    Constraint::MaxCost(_) => b.total_cost.total_cmp(&a.total_cost),
                };
                primary.then_with(|| b.threshold.total_cmp(&a.threshold))
            })
            .cloned();
        let mut grouped_queries: BTreeMap<String, Vec<&Observation>> = BTreeMap::new();
        for row in &calibrated {
            grouped_queries
                .entry(row.query_id.clone())
                .or_default()
                .push(row);
        }
        for (query_id, query_rows) in grouped_queries {
            let positives = query_rows.iter().filter(|r| r.relevant).count();
            let negatives = query_rows.len() - positives;
            let chosen = selected
                .as_ref()
                .map(|v| v.threshold)
                .unwrap_or(no_selection_threshold);
            let selected_count = query_rows.iter().filter(|r| r.score >= chosen).count();
            let true_positive = query_rows
                .iter()
                .filter(|r| r.score >= chosen && r.relevant)
                .count();
            per_query.push(QueryMetrics {
                query_id,
                source: source.clone(),
                positives,
                negatives,
                selected: selected_count,
                true_positive,
            });
        }
        sources.push(SourceReport {
            source,
            method: match options.method {
                Method::Quantile { .. } => "empirical_quantile",
                Method::PiecewiseLinear => "isotonic_piecewise_linear",
            }
            .into(),
            mapping,
            diagnostics,
            sweep,
            selected,
        });
    }
    Ok(Report { sources, per_query })
}

pub fn parse_input<R: Read>(reader: R) -> Result<Vec<Record>, CalibrationError> {
    read_jsonl(std::io::BufReader::new(reader))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<Record> {
        vec![
            Record::Query {
                query_id: "q1".into(),
            },
            Record::Query {
                query_id: "q2".into(),
            },
            Record::Document {
                doc_id: "d1".into(),
            },
            Record::Document {
                doc_id: "d2".into(),
            },
            Record::Label {
                query_id: "q1".into(),
                doc_id: "d1".into(),
                relevant: true,
            },
            Record::Label {
                query_id: "q1".into(),
                doc_id: "d2".into(),
                relevant: false,
            },
            Record::Label {
                query_id: "q2".into(),
                doc_id: "d1".into(),
                relevant: false,
            },
            Record::Label {
                query_id: "q2".into(),
                doc_id: "d2".into(),
                relevant: true,
            },
            Record::Score {
                query_id: "q1".into(),
                doc_id: "d1".into(),
                source: "dense".into(),
                score: 0.9,
            },
            Record::Score {
                query_id: "q1".into(),
                doc_id: "d2".into(),
                source: "dense".into(),
                score: 0.2,
            },
            Record::Score {
                query_id: "q2".into(),
                doc_id: "d1".into(),
                source: "dense".into(),
                score: 0.4,
            },
            Record::Score {
                query_id: "q2".into(),
                doc_id: "d2".into(),
                source: "dense".into(),
                score: 0.8,
            },
        ]
    }
    #[test]
    fn calibrates_monotonically_and_reports_exact_perfect_operating_point() {
        let options = Options {
            method: Method::PiecewiseLinear,
            ..Options::default()
        };
        let report = calibrate(&fixture(), &options).unwrap();
        let source = &report.sources[0];
        assert!(source.mapping.y.windows(2).all(|p| p[0] <= p[1]));
        let perfect = source
            .sweep
            .iter()
            .find(|m| m.true_positive == 2 && m.false_positive == 0)
            .unwrap();
        assert_eq!(
            (perfect.precision, perfect.recall, perfect.f_score),
            (1.0, 1.0, 1.0)
        );
    }
    #[test]
    fn jsonl_is_bounded_and_validated() {
        let input = b"{\"type\":\"query\",\"query_id\":\"q\"}\n";
        assert_eq!(read_jsonl(&input[..]).unwrap().len(), 1);
    }
}
