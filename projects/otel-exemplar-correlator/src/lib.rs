//! Bounded JSONL correlation of OpenTelemetry-style metric exemplars and spans.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::BufRead;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_total_bytes: usize,
    pub max_records: usize,
    pub max_exemplars: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: 1_048_576,
            max_total_bytes: 67_108_864,
            max_records: 100_000,
            max_exemplars: 100_000,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricRecord {
    pub metric: String,
    pub points: Vec<DataPoint>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataPoint {
    pub timestamp_unix_nano: u64,
    #[serde(default)]
    pub exemplars: Vec<Exemplar>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exemplar {
    pub trace_id: String,
    pub span_id: String,
    pub timestamp_unix_nano: u64,
    #[serde(default)]
    pub sampled: Option<bool>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpanRecord {
    pub trace_id: String,
    pub span_id: String,
    pub start_time_unix_nano: u64,
    pub end_time_unix_nano: u64,
    #[serde(default)]
    pub sampled: Option<bool>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Matched,
    MissingSpan,
    DuplicateSpan,
    AmbiguousSpan,
    TraceIdMismatch,
    TimestampOutOfWindow,
    SamplingMismatch,
}
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub metric: String,
    pub point_timestamp_unix_nano: u64,
    pub exemplar_timestamp_unix_nano: u64,
    pub trace_id: String,
    pub span_id: String,
    pub classification: Classification,
    pub span_matches: usize,
    pub timestamp_delta_nanos: Option<u64>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Coverage {
    pub exemplars: usize,
    pub matched: usize,
    pub missing_span: usize,
    pub duplicate_span: usize,
    pub ambiguous_span: usize,
    pub trace_id_mismatch: usize,
    pub timestamp_out_of_window: usize,
    pub sampling_mismatch: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub coverage: Coverage,
}

#[derive(Debug)]
pub enum InputError {
    Io(String),
    LineTooLong {
        stream: &'static str,
        line: usize,
        limit: usize,
    },
    TotalBytesLimit {
        stream: &'static str,
        limit: usize,
    },
    RecordLimit {
        stream: &'static str,
        limit: usize,
    },
    Malformed {
        stream: &'static str,
        line: usize,
        message: String,
    },
    ExemplarLimit {
        limit: usize,
    },
}
impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(s) => write!(f, "input I/O error: {s}"),
            Self::LineTooLong {
                stream,
                line,
                limit,
            } => write!(f, "{stream} line {line} exceeds {limit} byte limit"),
            Self::TotalBytesLimit { stream, limit } => {
                write!(f, "{stream} input exceeds {limit} byte limit")
            }
            Self::RecordLimit { stream, limit } => {
                write!(f, "{stream} record count exceeds {limit} limit")
            }
            Self::Malformed {
                stream,
                line,
                message,
            } => write!(f, "malformed {stream} JSONL at line {line}: {message}"),
            Self::ExemplarLimit { limit } => write!(f, "exemplar count exceeds {limit} limit"),
        }
    }
}
impl std::error::Error for InputError {}

fn read_jsonl<T: for<'de> Deserialize<'de>>(
    reader: impl BufRead,
    stream: &'static str,
    limits: Limits,
) -> Result<Vec<T>, InputError> {
    let mut out = Vec::new();
    let mut reader = reader;
    let mut total_bytes = 0usize;
    let mut line_no = 0usize;
    loop {
        let mut bytes = Vec::with_capacity(limits.max_line_bytes.min(8192));
        let mut newline = false;
        loop {
            let available = reader
                .fill_buf()
                .map_err(|e| InputError::Io(e.to_string()))?;
            if available.is_empty() {
                break;
            }
            let chunk_len = available
                .iter()
                .position(|b| *b == b'\n')
                .map_or(available.len(), |p| p + 1);
            let data_len = if available[chunk_len - 1] == b'\n' {
                chunk_len - 1
            } else {
                chunk_len
            };
            total_bytes = total_bytes.saturating_add(chunk_len);
            if total_bytes > limits.max_total_bytes {
                return Err(InputError::TotalBytesLimit {
                    stream,
                    limit: limits.max_total_bytes,
                });
            }
            if bytes.len().saturating_add(data_len) > limits.max_line_bytes {
                return Err(InputError::LineTooLong {
                    stream,
                    line: line_no + 1,
                    limit: limits.max_line_bytes,
                });
            }
            bytes.extend_from_slice(&available[..data_len]);
            newline = chunk_len > data_len;
            reader.consume(chunk_len);
            if newline {
                break;
            }
        }
        if bytes.is_empty() && !newline {
            break;
        }
        line_no += 1;
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if out.len() >= limits.max_records {
            return Err(InputError::RecordLimit {
                stream,
                limit: limits.max_records,
            });
        }
        let record = serde_json::from_slice(&bytes).map_err(|e| InputError::Malformed {
            stream,
            line: line_no,
            message: e.to_string(),
        })?;
        out.push(record);
    }
    Ok(out)
}

pub fn parse_metrics(
    reader: impl BufRead,
    limits: Limits,
) -> Result<Vec<MetricRecord>, InputError> {
    read_jsonl(reader, "metric", limits)
}
pub fn parse_spans(reader: impl BufRead, limits: Limits) -> Result<Vec<SpanRecord>, InputError> {
    read_jsonl(reader, "trace", limits)
}

fn valid_id(value: &str, n: usize) -> bool {
    value.len() == n * 2
        && value.bytes().all(|b| b.is_ascii_hexdigit())
        && value.bytes().any(|b| b != b'0')
}
pub fn correlate(
    metrics: &[MetricRecord],
    spans: &[SpanRecord],
    tolerance_nanos: u64,
    max_exemplars: usize,
) -> Result<Report, InputError> {
    let mut exemplar_count = 0;
    let mut index: BTreeMap<(&str, &str), Vec<&SpanRecord>> = BTreeMap::new();
    for span in spans {
        index
            .entry((&span.trace_id, &span.span_id))
            .or_default()
            .push(span);
    }
    let mut diagnostics = Vec::new();
    for metric in metrics {
        for point in &metric.points {
            for ex in &point.exemplars {
                exemplar_count += 1;
                if exemplar_count > max_exemplars {
                    return Err(InputError::ExemplarLimit {
                        limit: max_exemplars,
                    });
                }
                let (classification, count, span_delta) =
                    if !valid_id(&ex.trace_id, 16) || !valid_id(&ex.span_id, 8) {
                        (Classification::TraceIdMismatch, 0, None)
                    } else {
                        match index.get(&(ex.trace_id.as_str(), ex.span_id.as_str())) {
                            None => {
                                let same_span = spans
                                    .iter()
                                    .any(|s| s.span_id.eq_ignore_ascii_case(&ex.span_id));
                                (
                                    if same_span {
                                        Classification::TraceIdMismatch
                                    } else {
                                        Classification::MissingSpan
                                    },
                                    0,
                                    None,
                                )
                            }
                            Some(found) if found.len() > 1 => {
                                (Classification::DuplicateSpan, found.len(), None)
                            }
                            Some(found) => {
                                let span = found[0];
                                let d = if ex.timestamp_unix_nano < span.start_time_unix_nano {
                                    span.start_time_unix_nano - ex.timestamp_unix_nano
                                } else {
                                    ex.timestamp_unix_nano
                                        .saturating_sub(span.end_time_unix_nano)
                                };
                                if d > tolerance_nanos {
                                    (Classification::TimestampOutOfWindow, 1, Some(d))
                                } else if ex.sampled.is_some()
                                    && span.sampled.is_some()
                                    && ex.sampled != span.sampled
                                {
                                    (Classification::SamplingMismatch, 1, Some(d))
                                } else {
                                    (Classification::Matched, 1, Some(d))
                                }
                            }
                        }
                    };
                diagnostics.push(Diagnostic {
                    metric: metric.metric.clone(),
                    point_timestamp_unix_nano: point.timestamp_unix_nano,
                    exemplar_timestamp_unix_nano: ex.timestamp_unix_nano,
                    trace_id: ex.trace_id.to_ascii_lowercase(),
                    span_id: ex.span_id.to_ascii_lowercase(),
                    classification,
                    span_matches: count,
                    timestamp_delta_nanos: span_delta,
                });
            }
        }
    }
    diagnostics.sort_by(|a, b| {
        (
            &a.metric,
            a.point_timestamp_unix_nano,
            a.exemplar_timestamp_unix_nano,
            &a.trace_id,
            &a.span_id,
        )
            .cmp(&(
                &b.metric,
                b.point_timestamp_unix_nano,
                b.exemplar_timestamp_unix_nano,
                &b.trace_id,
                &b.span_id,
            ))
    });
    let mut coverage = Coverage {
        exemplars: diagnostics.len(),
        matched: 0,
        missing_span: 0,
        duplicate_span: 0,
        ambiguous_span: 0,
        trace_id_mismatch: 0,
        timestamp_out_of_window: 0,
        sampling_mismatch: 0,
    };
    for d in &diagnostics {
        match d.classification {
            Classification::Matched => coverage.matched += 1,
            Classification::MissingSpan => coverage.missing_span += 1,
            Classification::DuplicateSpan => coverage.duplicate_span += 1,
            Classification::AmbiguousSpan => coverage.ambiguous_span += 1,
            Classification::TraceIdMismatch => coverage.trace_id_mismatch += 1,
            Classification::TimestampOutOfWindow => coverage.timestamp_out_of_window += 1,
            Classification::SamplingMismatch => coverage.sampling_mismatch += 1,
        }
    }
    Ok(Report {
        diagnostics,
        coverage,
    })
}

/// CLI-facing combined bounded execution. Input streams remain independent and are not retained as raw bytes.
pub fn correlate_readers(
    metrics: impl BufRead,
    spans: impl BufRead,
    tolerance: u64,
    limits: Limits,
) -> Result<Report, InputError> {
    let m = parse_metrics(metrics, limits)?;
    let s = parse_spans(spans, limits)?;
    correlate(&m, &s, tolerance, limits.max_exemplars)
}
