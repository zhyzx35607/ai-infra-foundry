use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Read};

pub const DEFAULT_MAX_LINE_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Span {
    pub trace_id: String,
    pub span_id: String,
    pub timestamp_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub status: SpanStatus,
    #[serde(default)]
    pub attributes: BTreeMap<String, Value>,
    #[serde(default)]
    pub sampled_end: bool,
    #[serde(default)]
    pub estimated_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SpanStatus {
    #[default]
    Unset,
    Ok,
    Error,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Policy {
    Error,
    Latency { min_ms: u64 },
    Attribute { key: String, equals: Value },
    Probabilistic { rate: f64, seed: u64 },
    Any { policies: Vec<Policy> },
    All { policies: Vec<Policy> },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NamedPolicy {
    pub name: String,
    pub policy: Policy,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ComparisonConfig {
    pub policies: Vec<NamedPolicy>,
    #[serde(default = "default_max_traces")]
    pub max_traces: usize,
    #[serde(default = "default_max_bytes")]
    pub max_buffer_bytes: usize,
    #[serde(default = "default_incomplete")]
    pub incomplete: IncompleteBehavior,
}
fn default_max_traces() -> usize {
    10_000
}
fn default_max_bytes() -> usize {
    64 * 1024 * 1024
}
fn default_incomplete() -> IncompleteBehavior {
    IncompleteBehavior::Drop
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IncompleteBehavior {
    Sample,
    #[default]
    Drop,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ValidationDiagnostic {
    pub line: usize,
    pub message: String,
}

#[derive(Debug)]
pub struct IngestResult {
    pub spans: Vec<Span>,
    pub diagnostics: Vec<ValidationDiagnostic>,
}

/// Read newline-delimited spans with a strict per-record byte limit. Invalid lines are reported
/// and skipped, allowing one malformed record to be diagnosed without hiding subsequent records.
pub fn read_jsonl<R: BufRead>(
    reader: R,
    max_line_bytes: usize,
) -> Result<IngestResult, std::io::Error> {
    let mut spans = Vec::new();
    let mut diagnostics = Vec::new();
    let mut line = Vec::new();
    let mut line_number = 0usize;
    let mut reader = reader;
    loop {
        line.clear();
        let mut limited = reader
            .by_ref()
            .take(max_line_bytes.saturating_add(1) as u64);
        let read = limited.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        line_number += 1;
        let too_long =
            line.len() > max_line_bytes || (line.len() == max_line_bytes && !line.ends_with(b"\n"));
        if too_long {
            if !line.ends_with(b"\n") {
                discard_line(&mut reader)?;
            }
            diagnostics.push(ValidationDiagnostic {
                line: line_number,
                message: format!("record exceeds {max_line_bytes} byte limit"),
            });
            continue;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let parse = serde_json::from_slice::<Span>(&line);
        match parse {
            Ok(span) => match validate_span(&span) {
                Ok(()) => spans.push(span),
                Err(message) => diagnostics.push(ValidationDiagnostic {
                    line: line_number,
                    message,
                }),
            },
            Err(error) => diagnostics.push(ValidationDiagnostic {
                line: line_number,
                message: format!("invalid span JSON: {error}"),
            }),
        }
    }
    Ok(IngestResult { spans, diagnostics })
}

fn discard_line<R: BufRead>(reader: &mut R) -> Result<(), std::io::Error> {
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            return Ok(());
        }
        let consumed = buffer
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(buffer.len(), |index| index + 1);
        let reached_end = buffer[consumed - 1] == b'\n';
        reader.consume(consumed);
        if reached_end {
            return Ok(());
        }
    }
}

fn validate_span(span: &Span) -> Result<(), String> {
    if span.trace_id.trim().is_empty() {
        return Err("trace_id must not be empty".into());
    }
    if span.span_id.trim().is_empty() {
        return Err("span_id must not be empty".into());
    }
    if span.estimated_bytes == Some(0) {
        return Err("estimated_bytes must be positive when provided".into());
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PolicyResult {
    pub name: String,
    pub retained: bool,
    pub matched_rules: Vec<String>,
    pub reason: String,
    pub estimated_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TraceExplanation {
    pub trace_id: String,
    pub complete: bool,
    pub span_count: usize,
    pub policies: Vec<PolicyResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PolicySummary {
    pub name: String,
    pub retained_traces: usize,
    pub estimated_volume_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ComparisonReport {
    pub schema_version: u8,
    pub trace_count: usize,
    pub complete_traces: usize,
    pub incomplete_traces: usize,
    pub summaries: Vec<PolicySummary>,
    pub traces: Vec<TraceExplanation>,
}

pub fn compare(spans: &[Span], config: &ComparisonConfig) -> Result<ComparisonReport, String> {
    validate_config(config)?;
    let grouped = group_traces(spans);
    let complete = grouped
        .values()
        .filter(|(_, complete, _)| *complete)
        .count();
    let traces = grouped
        .into_iter()
        .map(|(trace_id, (items, is_complete, bytes))| {
            let policies = config
                .policies
                .iter()
                .map(|named| {
                    evaluate_trace(
                        named,
                        &trace_id,
                        &items,
                        is_complete,
                        bytes,
                        config.incomplete,
                    )
                })
                .collect();
            TraceExplanation {
                trace_id,
                complete: is_complete,
                span_count: items.len(),
                policies,
            }
        })
        .collect::<Vec<_>>();
    let summaries = config
        .policies
        .iter()
        .map(|named| {
            let (count, volume) = traces
                .iter()
                .filter_map(|trace| trace.policies.iter().find(|p| p.name == named.name))
                .filter(|p| p.retained)
                .fold((0usize, 0u64), |(count, bytes), p| {
                    (count + 1, bytes.saturating_add(p.estimated_bytes))
                });
            PolicySummary {
                name: named.name.clone(),
                retained_traces: count,
                estimated_volume_bytes: volume,
            }
        })
        .collect();
    Ok(ComparisonReport {
        schema_version: 1,
        trace_count: traces.len(),
        complete_traces: complete,
        incomplete_traces: traces.len() - complete,
        summaries,
        traces,
    })
}

fn group_traces(spans: &[Span]) -> BTreeMap<String, (Vec<&Span>, bool, u64)> {
    let mut groups: BTreeMap<String, (Vec<&Span>, bool, u64)> = BTreeMap::new();
    for span in spans {
        let group = groups
            .entry(span.trace_id.clone())
            .or_insert_with(|| (Vec::new(), false, 0));
        group.0.push(span);
        group.1 |= span.sampled_end;
        group.2 = group.2.saturating_add(
            span.estimated_bytes
                .unwrap_or_else(|| serde_json::to_vec(span).map_or(0, |bytes| bytes.len()) as u64),
        );
    }
    groups
}

fn evaluate_trace(
    named: &NamedPolicy,
    trace_id: &str,
    spans: &[&Span],
    complete: bool,
    bytes: u64,
    incomplete: IncompleteBehavior,
) -> PolicyResult {
    let matched_rules = spans
        .iter()
        .flat_map(|span| matched_rules(&named.policy, span, trace_id))
        .collect::<Vec<_>>();
    let retained = if complete {
        !matched_rules.is_empty()
    } else {
        incomplete == IncompleteBehavior::Sample
    };
    let reason = if !complete {
        match incomplete {
            IncompleteBehavior::Sample => "incomplete_sampled",
            IncompleteBehavior::Drop => "incomplete_dropped",
        }
    } else if retained {
        "policy_match"
    } else {
        "no_policy_match"
    };
    PolicyResult {
        name: named.name.clone(),
        retained,
        matched_rules,
        reason: reason.into(),
        estimated_bytes: bytes,
    }
}

fn matched_rules(policy: &Policy, span: &Span, trace_id: &str) -> Vec<String> {
    match policy {
        Policy::Error => {
            if span.status == SpanStatus::Error {
                vec!["error".into()]
            } else {
                Vec::new()
            }
        }
        Policy::Latency { min_ms } => {
            if span.duration_ms >= *min_ms {
                vec![format!("latency>={min_ms}ms")]
            } else {
                Vec::new()
            }
        }
        Policy::Attribute { key, equals } => {
            if span.attributes.get(key) == Some(equals) {
                vec![format!("attribute:{key}")]
            } else {
                Vec::new()
            }
        }
        Policy::Probabilistic { rate, seed } => {
            if sample_probability(trace_id, *rate, *seed) {
                vec![format!("probabilistic:{rate}")]
            } else {
                Vec::new()
            }
        }
        Policy::Any { policies } => policies
            .iter()
            .flat_map(|p| matched_rules(p, span, trace_id))
            .collect(),
        Policy::All { policies } => {
            let all_match = policies
                .iter()
                .all(|p| !matched_rules(p, span, trace_id).is_empty());
            if all_match {
                policies
                    .iter()
                    .flat_map(|p| matched_rules(p, span, trace_id))
                    .collect()
            } else {
                Vec::new()
            }
        }
    }
}

fn probability_threshold(rate: f64) -> u64 {
    if rate <= 0.0 {
        0
    } else if rate >= 1.0 {
        u64::MAX
    } else {
        (rate * (u64::MAX as f64)) as u64
    }
}

fn sample_probability(trace_id: &str, rate: f64, seed: u64) -> bool {
    if rate <= 0.0 {
        false
    } else if rate >= 1.0 {
        true
    } else {
        hash_trace(trace_id, seed) < probability_threshold(rate)
    }
}

fn hash_trace(trace_id: &str, seed: u64) -> u64 {
    trace_id
        .bytes()
        .fold(0xcbf29ce484222325u64 ^ seed, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        })
}

fn validate_config(config: &ComparisonConfig) -> Result<(), String> {
    if config.policies.is_empty() {
        return Err("at least one policy is required".into());
    }
    if config.max_traces == 0 || config.max_buffer_bytes == 0 {
        return Err("buffer limits must be positive".into());
    }
    let mut names = std::collections::HashSet::new();
    for named in &config.policies {
        if named.name.trim().is_empty() || !names.insert(&named.name) {
            return Err("policy names must be non-empty and unique".into());
        }
        validate_policy(&named.policy)?;
    }
    Ok(())
}

fn validate_policy(policy: &Policy) -> Result<(), String> {
    match policy {
        Policy::Probabilistic { rate, .. } if !rate.is_finite() || !(0.0..=1.0).contains(rate) => {
            Err("probability rate must be finite and between 0 and 1".into())
        }
        Policy::Any { policies } | Policy::All { policies } => {
            if policies.is_empty() {
                return Err("composite policy must contain at least one policy".into());
            }
            policies.iter().try_for_each(validate_policy)
        }
        _ => Ok(()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvictionOutcome {
    Added,
    Completed(BufferedDecision),
    Evicted(BufferedDecision),
    RejectedOversize { trace_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferedDecision {
    pub trace_id: String,
    pub complete: bool,
    pub span_count: usize,
    pub retained: bool,
    pub reason: String,
}

#[derive(Debug)]
struct BufferedTrace {
    spans: Vec<Span>,
    bytes: usize,
    first_seen: u64,
    complete: bool,
}

/// Bounded streaming completion buffer. Capacity pressure resolves the oldest buffered trace
/// using the configured incomplete behavior before accepting the incoming span.
pub struct TraceBuffer {
    max_traces: usize,
    max_bytes: usize,
    incomplete: IncompleteBehavior,
    buffered_bytes: usize,
    traces: HashMap<String, BufferedTrace>,
}

impl TraceBuffer {
    pub fn new(
        max_traces: usize,
        max_bytes: usize,
        incomplete: IncompleteBehavior,
    ) -> Result<Self, String> {
        if max_traces == 0 || max_bytes == 0 {
            return Err("buffer limits must be positive".into());
        }
        Ok(Self {
            max_traces,
            max_bytes,
            incomplete,
            buffered_bytes: 0,
            traces: HashMap::new(),
        })
    }

    pub fn buffered_bytes(&self) -> usize {
        self.buffered_bytes
    }
    pub fn trace_count(&self) -> usize {
        self.traces.len()
    }

    pub fn ingest(&mut self, span: Span) -> Vec<EvictionOutcome> {
        let size_u64 = span
            .estimated_bytes
            .unwrap_or_else(|| serde_json::to_vec(&span).map_or(0, |bytes| bytes.len() as u64));
        let id = span.trace_id.clone();
        let Ok(size) = usize::try_from(size_u64) else {
            return vec![EvictionOutcome::RejectedOversize { trace_id: id }];
        };
        if size > self.max_bytes {
            return vec![EvictionOutcome::RejectedOversize { trace_id: id }];
        }
        let mut outcomes = Vec::new();
        while ((!self.traces.contains_key(&id) && self.traces.len() >= self.max_traces)
            || self.buffered_bytes.saturating_add(size) > self.max_bytes)
            && !self.traces.is_empty()
        {
            if let Some(evicted) = self.evict_oldest() {
                outcomes.push(evicted);
            }
        }
        let trace = self
            .traces
            .entry(id.clone())
            .or_insert_with(|| BufferedTrace {
                spans: Vec::new(),
                bytes: 0,
                first_seen: span.timestamp_ms,
                complete: false,
            });
        trace.bytes += size;
        trace.complete |= span.sampled_end;
        trace.spans.push(span);
        self.buffered_bytes += size;
        if self.traces.get(&id).is_some_and(|trace| trace.complete) {
            if let Some(trace) = self.remove_trace(&id) {
                outcomes.push(EvictionOutcome::Completed(explain_buffered(
                    id,
                    trace,
                    true,
                    self.incomplete,
                )));
            }
        } else if outcomes.is_empty() {
            outcomes.push(EvictionOutcome::Added);
        }
        outcomes
    }

    pub fn flush_incomplete(&mut self) -> Vec<EvictionOutcome> {
        let ids = self.traces.keys().cloned().collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| {
                self.remove_trace(&id).map(|trace| {
                    EvictionOutcome::Evicted(explain_buffered(id, trace, false, self.incomplete))
                })
            })
            .collect()
    }

    fn evict_oldest(&mut self) -> Option<EvictionOutcome> {
        let oldest = self
            .traces
            .iter()
            .min_by_key(|(_, trace)| (trace.first_seen, trace.spans[0].trace_id.as_str()))
            .map(|(id, _)| id.clone())?;
        self.remove_trace(&oldest).map(|trace| {
            EvictionOutcome::Evicted(explain_buffered(oldest, trace, false, self.incomplete))
        })
    }

    fn remove_trace(&mut self, id: &str) -> Option<BufferedTrace> {
        let trace = self.traces.remove(id)?;
        self.buffered_bytes -= trace.bytes;
        Some(trace)
    }
}

fn explain_buffered(
    id: String,
    trace: BufferedTrace,
    complete: bool,
    incomplete: IncompleteBehavior,
) -> BufferedDecision {
    let retained = if complete {
        false
    } else {
        incomplete == IncompleteBehavior::Sample
    };
    let reason = if complete {
        "awaiting_policy"
    } else if retained {
        "incomplete_sampled"
    } else {
        "incomplete_dropped"
    };
    BufferedDecision {
        trace_id: id,
        complete,
        span_count: trace.spans.len(),
        retained,
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn span(trace: &str, id: &str, end: bool, duration: u64, status: SpanStatus) -> Span {
        Span {
            trace_id: trace.into(),
            span_id: id.into(),
            timestamp_ms: 1,
            duration_ms: duration,
            status,
            attributes: BTreeMap::new(),
            sampled_end: end,
            estimated_bytes: Some(20),
        }
    }

    #[test]
    fn bounded_jsonl_diagnostics_skip_bad_and_oversized_lines() {
        let input = b"{\"trace_id\":\"a\",\"span_id\":\"s\",\"timestamp_ms\":1}\nnot-json\n{\"trace_id\":\"longlong\",\"span_id\":\"s\",\"timestamp_ms\":1}\n";
        let result = read_jsonl(Cursor::new(input), 50).unwrap();
        assert_eq!(result.spans.len(), 1);
        assert_eq!(result.diagnostics.len(), 2);
    }

    #[test]
    fn comparison_is_deterministic_and_explains_composed_rules() {
        let mut attributes = BTreeMap::new();
        attributes.insert("route".into(), Value::String("checkout".into()));
        let mut item = span("trace-a", "span-a", true, 90, SpanStatus::Error);
        item.attributes = attributes;
        let config = ComparisonConfig {
            policies: vec![
                NamedPolicy {
                    name: "important".into(),
                    policy: Policy::Any {
                        policies: vec![Policy::Error, Policy::Latency { min_ms: 50 }],
                    },
                },
                NamedPolicy {
                    name: "sampled".into(),
                    policy: Policy::Probabilistic { rate: 0.5, seed: 7 },
                },
            ],
            max_traces: 10,
            max_buffer_bytes: 1000,
            incomplete: IncompleteBehavior::Drop,
        };
        let first = serde_json::to_vec(&compare(&[item.clone()], &config).unwrap()).unwrap();
        let second = serde_json::to_vec(&compare(&[item], &config).unwrap()).unwrap();
        assert_eq!(first, second);
        let report: ComparisonReport = serde_json::from_slice(&first).unwrap();
        assert!(report.traces[0].policies[0].retained);
        assert_eq!(
            report.traces[0].policies[0].matched_rules,
            vec!["error", "latency>=50ms"]
        );
    }

    #[test]
    fn buffer_evicts_oldest_and_resolves_incomplete_explicitly() {
        let mut buffer = TraceBuffer::new(1, 100, IncompleteBehavior::Sample).unwrap();
        assert_eq!(
            buffer.ingest(span("a", "a1", false, 0, SpanStatus::Unset)),
            vec![EvictionOutcome::Added]
        );
        let outcomes = buffer.ingest(span("b", "b1", true, 0, SpanStatus::Unset));
        assert!(matches!(outcomes[0], EvictionOutcome::Evicted(_)));
        assert!(matches!(outcomes[1], EvictionOutcome::Completed(_)));
        assert_eq!(buffer.buffered_bytes(), 0);
    }
}
