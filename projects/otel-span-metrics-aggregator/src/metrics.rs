use crate::model::{Span, SpanStatus};
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;

const OVERFLOW_DIMENSION: &str = "__overflow__";
const MAX_EXEMPLARS_PER_SERIES: usize = 4;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SeriesKey {
    pub service: String,
    pub route: String,
    pub status: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DependencyKey {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HistogramBucket {
    /// An absent upper bound represents the positive-infinity bucket.
    pub upper_bound_seconds: Option<f64>,
    /// Bucket counts are cumulative, as in the OTLP explicit-bucket histogram.
    pub count: u64,
}

/// Mergeable explicit-bucket latency histogram. `buckets` includes a final
/// positive-infinity bucket and stores cumulative counts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LatencyHistogram {
    pub count: u64,
    pub sum_seconds: f64,
    pub buckets: Vec<HistogramBucket>,
}

impl LatencyHistogram {
    pub fn new(mut bounds_seconds: Vec<f64>) -> Self {
        bounds_seconds.retain(|bound| bound.is_finite() && *bound >= 0.0);
        bounds_seconds.sort_by(f64::total_cmp);
        bounds_seconds.dedup_by(|left, right| left.total_cmp(right).is_eq());

        let mut buckets = bounds_seconds
            .into_iter()
            .map(|upper_bound_seconds| HistogramBucket {
                upper_bound_seconds: Some(upper_bound_seconds),
                count: 0,
            })
            .collect::<Vec<_>>();
        buckets.push(HistogramBucket {
            upper_bound_seconds: None,
            count: 0,
        });

        Self {
            count: 0,
            sum_seconds: 0.0,
            buckets,
        }
    }

    pub fn observe(&mut self, value_seconds: f64) {
        if !value_seconds.is_finite() || value_seconds < 0.0 {
            return;
        }

        self.count = self.count.saturating_add(1);
        self.sum_seconds += value_seconds;
        let first_matching_bucket = self
            .buckets
            .iter()
            .position(|bucket| {
                bucket
                    .upper_bound_seconds
                    .is_none_or(|upper_bound| value_seconds <= upper_bound)
            })
            .unwrap_or(self.buckets.len() - 1);
        for bucket in &mut self.buckets[first_matching_bucket..] {
            bucket.count = bucket.count.saturating_add(1);
        }
    }

    /// Merge another histogram with the same bucket boundaries.
    pub fn merge(&mut self, other: &Self) -> Result<(), HistogramMergeError> {
        if self
            .buckets
            .iter()
            .map(|bucket| bucket.upper_bound_seconds)
            .ne(other
                .buckets
                .iter()
                .map(|bucket| bucket.upper_bound_seconds))
        {
            return Err(HistogramMergeError::IncompatibleBuckets);
        }

        self.count = self.count.saturating_add(other.count);
        self.sum_seconds += other.sum_seconds;
        for (destination, source) in self.buckets.iter_mut().zip(&other.buckets) {
            destination.count = destination.count.saturating_add(source.count);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistogramMergeError {
    IncompatibleBuckets,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Exemplar {
    pub trace_id: String,
    pub span_id: String,
    pub value_seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SeriesMetrics {
    pub requests: u64,
    pub errors: u64,
    pub error_rate: f64,
    pub duration: LatencyHistogram,
    pub exemplars: Vec<Exemplar>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SeriesRecord {
    pub key: SeriesKey,
    pub metrics: SeriesMetrics,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DependencyEdge {
    pub source: String,
    pub target: String,
    pub calls: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MetricSnapshot {
    pub series: Vec<SeriesRecord>,
    pub dependencies: Vec<DependencyEdge>,
    pub dropped_series: u64,
    pub overflow_mapped_spans: u64,
    pub dropped_dependency_edges: u64,
}

impl SeriesMetrics {
    fn new(histogram_bounds_seconds: &[f64]) -> Self {
        Self {
            requests: 0,
            errors: 0,
            error_rate: 0.0,
            duration: LatencyHistogram::new(histogram_bounds_seconds.to_vec()),
            exemplars: Vec::new(),
        }
    }

    fn record(&mut self, span: &Span, duration_seconds: f64, is_error: bool) {
        self.requests = self.requests.saturating_add(1);
        if is_error {
            self.errors = self.errors.saturating_add(1);
        }
        self.error_rate = self.errors as f64 / self.requests as f64;
        self.duration.observe(duration_seconds);

        if !span.trace_id.is_empty() && !span.span_id.is_empty() {
            let exemplar = Exemplar {
                trace_id: span.trace_id.clone(),
                span_id: span.span_id.clone(),
                value_seconds: duration_seconds,
            };
            if self.exemplars.iter().any(|existing| {
                existing.trace_id == exemplar.trace_id && existing.span_id == exemplar.span_id
            }) {
                return;
            }
            self.exemplars.push(exemplar);
            self.exemplars.sort_by(|left, right| {
                (&left.trace_id, &left.span_id).cmp(&(&right.trace_id, &right.span_id))
            });
            self.exemplars.truncate(MAX_EXEMPLARS_PER_SERIES);
        }
    }
}

/// Per-window metrics with a strict budget for ordinary metric series and
/// dependency edges. Excess series are folded into one fixed overflow key.
#[derive(Clone, Debug)]
pub struct MetricAccumulator {
    series: BTreeMap<SeriesKey, SeriesMetrics>,
    dependencies: BTreeMap<DependencyKey, u64>,
    /// Span admissions rejected by the budget. Repeated overflow samples each
    /// increment this counter because rejected keys are not retained.
    pub dropped_series: u64,
    /// Span samples folded into the fixed overflow metric series.
    pub overflow_mapped_spans: u64,
    /// Dependency samples folded into the fixed overflow dependency edge.
    pub dropped_dependency_edges: u64,
    max_series: usize,
    histogram_bounds_seconds: Vec<f64>,
}

impl MetricAccumulator {
    /// Limit ordinary series and dependency edges to `max_series`, with one
    /// additional reserved overflow entry for each output dimension.
    pub fn new(max_series: usize, histogram_bounds_seconds: Vec<f64>) -> Self {
        let normalized = LatencyHistogram::new(histogram_bounds_seconds)
            .buckets
            .into_iter()
            .filter_map(|bucket| bucket.upper_bound_seconds)
            .collect();

        Self {
            series: BTreeMap::new(),
            dependencies: BTreeMap::new(),
            dropped_series: 0,
            overflow_mapped_spans: 0,
            dropped_dependency_edges: 0,
            max_series,
            histogram_bounds_seconds: normalized,
        }
    }

    pub fn record_span(&mut self, span: &Span) {
        let route = route_for_span(span);
        let is_error = span_is_error(span);
        let status = if is_error {
            "error"
        } else {
            match &span.status {
                SpanStatus::Unset => "unset",
                SpanStatus::Ok => "ok",
                SpanStatus::Error => "error",
            }
        };
        let key = SeriesKey {
            service: span.service_name.clone(),
            route,
            status: status.to_owned(),
        };
        let key = if self.series.contains_key(&key) || self.series.len() < self.max_series {
            key
        } else {
            self.dropped_series = self.dropped_series.saturating_add(1);
            self.overflow_mapped_spans = self.overflow_mapped_spans.saturating_add(1);
            overflow_series_key()
        };

        let duration_seconds = span
            .end_time_unix_nano
            .saturating_sub(span.start_time_unix_nano) as f64
            / 1_000_000_000.0;
        self.series
            .entry(key)
            .or_insert_with(|| SeriesMetrics::new(&self.histogram_bounds_seconds))
            .record(span, duration_seconds, is_error);
    }

    pub fn record_dependency(&mut self, source: &str, target: &str) {
        let key = DependencyKey {
            source: source.to_owned(),
            target: target.to_owned(),
        };
        let key =
            if self.dependencies.contains_key(&key) || self.dependencies.len() < self.max_series {
                key
            } else {
                self.dropped_dependency_edges = self.dropped_dependency_edges.saturating_add(1);
                DependencyKey {
                    source: OVERFLOW_DIMENSION.to_owned(),
                    target: OVERFLOW_DIMENSION.to_owned(),
                }
            };
        let count = self.dependencies.entry(key).or_default();
        *count = count.saturating_add(1);
    }

    pub fn snapshot(&self) -> MetricSnapshot {
        let series = self
            .series
            .iter()
            .map(|(key, metrics)| SeriesRecord {
                key: key.clone(),
                metrics: metrics.clone(),
            })
            .collect();
        let dependencies = self
            .dependencies
            .iter()
            .map(|(key, calls)| DependencyEdge {
                source: key.source.clone(),
                target: key.target.clone(),
                calls: *calls,
            })
            .collect();

        MetricSnapshot {
            series,
            dependencies,
            dropped_series: self.dropped_series,
            overflow_mapped_spans: self.overflow_mapped_spans,
            dropped_dependency_edges: self.dropped_dependency_edges,
        }
    }
}

impl Serialize for MetricAccumulator {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.snapshot().serialize(serializer)
    }
}

fn route_for_span(span: &Span) -> String {
    attribute_string(&span.attributes, "http.route")
        .or_else(|| attribute_string(&span.attributes, "url.template"))
        .filter(|route| !route.is_empty())
        .unwrap_or_else(|| span.name.clone())
}

fn attribute_string(attributes: &BTreeMap<String, Value>, key: &str) -> Option<String> {
    attributes
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn span_is_error(span: &Span) -> bool {
    if span.status == SpanStatus::Error {
        return true;
    }
    span.attributes
        .get("http.response.status_code")
        .or_else(|| span.attributes.get("http.status_code"))
        .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
        .is_some_and(|code| code >= 500)
}

fn overflow_series_key() -> SeriesKey {
    SeriesKey {
        service: OVERFLOW_DIMENSION.to_owned(),
        route: OVERFLOW_DIMENSION.to_owned(),
        status: OVERFLOW_DIMENSION.to_owned(),
    }
}
