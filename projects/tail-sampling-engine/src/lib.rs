use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{self, Write};

const TRACE_OVERHEAD_BYTES: usize = 256;
const SPAN_OVERHEAD_BYTES: usize = 256;
const ATTRIBUTE_OVERHEAD_BYTES: usize = 32;
const MAX_POLICY_DEPTH: usize = 64;

fn default_max_traces() -> usize {
    10_000
}

fn default_max_buffer_bytes() -> usize {
    64 * 1024 * 1024
}

fn default_timeout_ms() -> u64 {
    30_000
}

fn default_closed_traces() -> usize {
    4_096
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Span {
    pub trace_id: String,
    #[serde(default)]
    pub tenant_id: String,
    pub span_id: String,
    #[serde(default)]
    pub parent_span_id: Option<String>,
    pub timestamp_ms: u64,
    #[serde(default)]
    pub observed_at_ms: Option<u64>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub status: SpanStatus,
    #[serde(default)]
    pub attributes: BTreeMap<String, Value>,
    /// Marks the final span of a trace when the producer knows trace completion.
    #[serde(default)]
    pub sampled_end: bool,
    /// Optional producer estimate. The engine never trusts an estimate smaller than the
    /// serialized span size when enforcing its configured buffer limit.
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
pub enum SamplingPolicy {
    Error,
    Latency { min_ms: u64 },
    Attribute { key: String, equals: Value },
    Probability { rate: f64, seed: u64 },
    Any { policies: Vec<SamplingPolicy> },
    All { policies: Vec<SamplingPolicy> },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct NamedPolicy {
    pub name: String,
    pub policy: SamplingPolicy,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TenantBudget {
    /// Maximum retained traces during each fixed window.
    pub limit: u64,
    pub window_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LateSpanPolicy {
    #[default]
    Drop,
    Reopen,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct EngineConfig {
    pub policies: Vec<NamedPolicy>,
    pub max_traces: usize,
    pub max_buffer_bytes: usize,
    pub trace_timeout_ms: u64,
    pub late_span_policy: LateSpanPolicy,
    pub max_closed_traces: usize,
    pub tenant_budgets: BTreeMap<String, TenantBudget>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            policies: Vec::new(),
            max_traces: default_max_traces(),
            max_buffer_bytes: default_max_buffer_bytes(),
            trace_timeout_ms: default_timeout_ms(),
            late_span_policy: LateSpanPolicy::default(),
            max_closed_traces: default_closed_traces(),
            tenant_budgets: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompletionReason {
    EndMarker,
    Timeout,
    Evicted,
    Flush,
    OversizedSpan,
    LateSpanDropped,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PolicyEvaluation {
    pub name: String,
    pub matched: bool,
    pub explanation: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Decision {
    pub trace_id: String,
    pub tenant_id: String,
    pub sampled: bool,
    pub complete: bool,
    pub root_present: bool,
    pub completion: CompletionReason,
    pub span_count: usize,
    pub estimated_bytes: usize,
    pub winning_policy: Option<String>,
    pub policies: Vec<PolicyEvaluation>,
    pub reason: String,
    /// Present only for retained traces so dropped output cannot leak buffered payloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spans: Option<Vec<Span>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Metrics {
    pub processed_spans: u64,
    pub retained_traces: u64,
    pub dropped_traces: u64,
    pub completed_traces: u64,
    pub timed_out_traces: u64,
    pub evicted_traces: u64,
    pub flushed_traces: u64,
    pub oversized_spans: u64,
    /// Number of incoming spans that caused at least one capacity eviction or rejection.
    pub overflow_spans: u64,
    pub overflow_evictions: u64,
    pub late_spans_dropped: u64,
    pub budget_dropped_traces: u64,
    pub buffered_traces: usize,
    pub buffered_bytes: usize,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct TraceKey {
    tenant_id: String,
    trace_id: String,
}

struct BufferedTrace {
    key: TraceKey,
    spans: Vec<Span>,
    span_ids: std::collections::HashSet<String>,
    bytes: usize,
    last_activity_ms: u64,
    root_present: bool,
}

#[derive(Clone, Copy, Debug)]
struct BudgetWindow {
    window: u64,
    used: u64,
}

pub struct Sampler {
    config: EngineConfig,
    traces: HashMap<TraceKey, BufferedTrace>,
    deadlines: BTreeMap<(u64, TraceKey), ()>,
    closed: HashMap<TraceKey, ()>,
    closed_order: VecDeque<TraceKey>,
    budget_windows: HashMap<String, BudgetWindow>,
    logical_now_ms: u64,
    metrics: Metrics,
}

impl Sampler {
    pub fn new(config: EngineConfig) -> Result<Self, String> {
        validate_config(&config)?;
        Ok(Self {
            config,
            traces: HashMap::new(),
            deadlines: BTreeMap::new(),
            closed: HashMap::new(),
            closed_order: VecDeque::new(),
            budget_windows: HashMap::new(),
            logical_now_ms: 0,
            metrics: Metrics::default(),
        })
    }

    /// Ingest using the span's observed time, falling back to its event timestamp.
    pub fn ingest(&mut self, span: Span) -> Vec<Decision> {
        let now_ms = span.observed_at_ms.unwrap_or(span.timestamp_ms);
        self.ingest_at(now_ms, span)
    }

    /// Ingest a span with an explicit arrival clock, independent of event-time ordering.
    pub fn ingest_at(&mut self, now_ms: u64, span: Span) -> Vec<Decision> {
        let mut decisions = self.advance_time(now_ms);
        self.metrics.processed_spans = self.metrics.processed_spans.saturating_add(1);
        let key = TraceKey {
            tenant_id: span.tenant_id.clone(),
            trace_id: span.trace_id.clone(),
        };

        if self.closed.contains_key(&key) {
            match self.config.late_span_policy {
                LateSpanPolicy::Drop => {
                    self.metrics.late_spans_dropped =
                        self.metrics.late_spans_dropped.saturating_add(1);
                    self.metrics.dropped_traces = self.metrics.dropped_traces.saturating_add(1);
                    decisions.push(self.late_span_decision(span));
                    return decisions;
                }
                LateSpanPolicy::Reopen => self.remove_closed(&key),
            }
        }

        let duplicate = self
            .traces
            .get(&key)
            .is_some_and(|trace| trace.span_ids.contains(&span.span_id));
        if duplicate {
            if span.sampled_end {
                if let Some(decision) = self.close_trace(&key, CompletionReason::EndMarker) {
                    decisions.push(decision);
                }
            }
            return decisions;
        }

        let span_bytes = match span_buffer_size(&span) {
            Ok(size) => size,
            Err(error) => {
                decisions.push(self.oversized_span_decision(span, error));
                return decisions;
            }
        };
        if span_bytes.saturating_add(trace_overhead_bytes(&key)) > self.config.max_buffer_bytes {
            decisions.push(
                self.oversized_span_decision(
                    span,
                    "span exceeds configured buffer capacity".into(),
                ),
            );
            return decisions;
        }

        let mut overflow_pressure = false;
        loop {
            let is_new = !self.traces.contains_key(&key);
            let required = span_bytes.saturating_add(if is_new {
                trace_overhead_bytes(&key)
            } else {
                0
            });
            let over_trace_limit = is_new && self.traces.len() >= self.config.max_traces;
            let over_byte_limit =
                self.metrics.buffered_bytes.saturating_add(required) > self.config.max_buffer_bytes;
            if !over_trace_limit && !over_byte_limit {
                break;
            }
            overflow_pressure = true;
            if self.traces.is_empty() {
                decisions.push(self.oversized_span_decision(
                    span,
                    "span cannot fit in the configured buffer".into(),
                ));
                return decisions;
            }
            if let Some(evicted) = self.evict_oldest() {
                if evicted.trace_id == key.trace_id && evicted.tenant_id == key.tenant_id {
                    self.remove_closed(&key);
                }
                decisions.push(evicted);
            }
        }
        if overflow_pressure {
            self.metrics.overflow_spans = self.metrics.overflow_spans.saturating_add(1);
        }

        let now = self.logical_now_ms;
        if let Some(previous) = self.traces.get(&key) {
            self.remove_deadline(&key, previous.last_activity_ms);
        }
        let trace = self
            .traces
            .entry(key.clone())
            .or_insert_with(|| BufferedTrace {
                key: key.clone(),
                spans: Vec::new(),
                span_ids: std::collections::HashSet::new(),
                bytes: trace_overhead_bytes(&key),
                last_activity_ms: now,
                root_present: false,
            });

        trace.span_ids.insert(span.span_id.clone());

        trace.bytes = trace.bytes.saturating_add(span_bytes);
        trace.last_activity_ms = now;
        trace.root_present |= span.parent_span_id.is_none();
        self.metrics.buffered_bytes = self.metrics.buffered_bytes.saturating_add(span_bytes);
        if trace.spans.is_empty() {
            self.metrics.buffered_bytes = self
                .metrics
                .buffered_bytes
                .saturating_add(trace_overhead_bytes(&key));
        }
        let closes_trace = span.sampled_end;
        trace.spans.push(span);
        self.deadlines.insert(
            (
                now.saturating_add(self.config.trace_timeout_ms),
                key.clone(),
            ),
            (),
        );
        self.refresh_buffer_metrics();

        if closes_trace {
            if let Some(decision) = self.close_trace(&key, CompletionReason::EndMarker) {
                decisions.push(decision);
            }
        }
        decisions
    }

    /// Advance the monotonic logical clock and finalize traces whose idle deadline is due.
    pub fn advance_time(&mut self, now_ms: u64) -> Vec<Decision> {
        self.logical_now_ms = self.logical_now_ms.max(now_ms);
        let mut decisions = Vec::new();
        while let Some(((deadline, key), _)) = self.deadlines.first_key_value() {
            if *deadline > self.logical_now_ms {
                break;
            }
            let key = key.clone();
            self.deadlines.pop_first();
            if let Some(decision) = self.close_trace(&key, CompletionReason::Timeout) {
                decisions.push(decision);
            }
        }
        decisions
    }

    /// Finalize all active traces in deterministic deadline and trace-key order.
    pub fn flush(&mut self) -> Vec<Decision> {
        let keys: Vec<_> = self
            .traces
            .values()
            .map(|trace| (trace.last_activity_ms, trace.key.clone()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|(_, key)| key)
            .collect();
        keys.into_iter()
            .filter_map(|key| self.close_trace(&key, CompletionReason::Flush))
            .collect()
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics.clone()
    }

    pub fn buffered_traces(&self) -> usize {
        self.traces.len()
    }

    pub fn buffered_bytes(&self) -> usize {
        self.metrics.buffered_bytes
    }

    /// Return the earliest idle deadline so a host event loop can arm a flush timer.
    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.deadlines
            .first_key_value()
            .map(|((deadline, _), _)| *deadline)
    }

    fn close_trace(&mut self, key: &TraceKey, completion: CompletionReason) -> Option<Decision> {
        let trace = self.traces.remove(key)?;
        self.remove_deadline(key, trace.last_activity_ms);
        self.metrics.buffered_bytes = self.metrics.buffered_bytes.saturating_sub(trace.bytes);
        self.refresh_buffer_metrics();
        match completion {
            CompletionReason::EndMarker => {
                self.metrics.completed_traces = self.metrics.completed_traces.saturating_add(1);
            }
            CompletionReason::Timeout => {
                self.metrics.timed_out_traces = self.metrics.timed_out_traces.saturating_add(1);
            }
            CompletionReason::Evicted => {
                self.metrics.evicted_traces = self.metrics.evicted_traces.saturating_add(1);
                self.metrics.overflow_evictions = self.metrics.overflow_evictions.saturating_add(1);
            }
            CompletionReason::Flush => {
                self.metrics.flushed_traces = self.metrics.flushed_traces.saturating_add(1);
            }
            CompletionReason::OversizedSpan | CompletionReason::LateSpanDropped => {}
        }
        let decision = self.decide(trace, completion);
        self.remember_closed(key.clone());
        Some(decision)
    }

    fn evict_oldest(&mut self) -> Option<Decision> {
        let key = self
            .traces
            .values()
            .min_by(|left, right| {
                (left.last_activity_ms, &left.key).cmp(&(right.last_activity_ms, &right.key))
            })
            .map(|trace| trace.key.clone())?;
        self.close_trace(&key, CompletionReason::Evicted)
    }

    fn decide(&mut self, trace: BufferedTrace, completion: CompletionReason) -> Decision {
        let evaluations = self
            .config
            .policies
            .iter()
            .map(|named| {
                let result = evaluate_policy(&named.policy, &trace.spans, &trace.key.trace_id);
                PolicyEvaluation {
                    name: named.name.clone(),
                    matched: result.matched,
                    explanation: result.explanation,
                }
            })
            .collect::<Vec<_>>();
        let winning_policy = evaluations
            .iter()
            .find(|evaluation| evaluation.matched)
            .map(|evaluation| evaluation.name.clone());
        let mut sampled = winning_policy.is_some();
        let mut reason = winning_policy.as_ref().map_or_else(
            || "no sampling policy matched".to_owned(),
            |name| format!("sampling policy {name:?} matched"),
        );
        reason = format!("{}: {reason}", completion_label(completion));

        if sampled {
            if let Some(budget) = self.config.tenant_budgets.get(&trace.key.tenant_id) {
                let window = self.logical_now_ms / budget.window_ms;
                let state = self
                    .budget_windows
                    .entry(trace.key.tenant_id.clone())
                    .or_insert(BudgetWindow { window, used: 0 });
                if state.window != window {
                    *state = BudgetWindow { window, used: 0 };
                }
                if state.used >= budget.limit {
                    sampled = false;
                    self.metrics.budget_dropped_traces =
                        self.metrics.budget_dropped_traces.saturating_add(1);
                    reason.push_str(&format!(
                        "; tenant budget exhausted ({}/{}) in window {}",
                        state.used, budget.limit, window
                    ));
                } else {
                    state.used = state.used.saturating_add(1);
                    reason.push_str(&format!("; tenant budget {}/{}", state.used, budget.limit));
                }
            }
        }

        if sampled {
            self.metrics.retained_traces = self.metrics.retained_traces.saturating_add(1);
        } else {
            self.metrics.dropped_traces = self.metrics.dropped_traces.saturating_add(1);
        }
        Decision {
            trace_id: trace.key.trace_id,
            tenant_id: trace.key.tenant_id,
            sampled,
            complete: completion == CompletionReason::EndMarker,
            root_present: trace.root_present,
            completion,
            span_count: trace.spans.len(),
            estimated_bytes: trace.bytes,
            winning_policy,
            policies: evaluations,
            reason,
            spans: sampled.then_some(trace.spans),
        }
    }

    fn oversized_span_decision(&mut self, span: Span, explanation: String) -> Decision {
        self.metrics.oversized_spans = self.metrics.oversized_spans.saturating_add(1);
        self.metrics.overflow_spans = self.metrics.overflow_spans.saturating_add(1);
        self.metrics.dropped_traces = self.metrics.dropped_traces.saturating_add(1);
        Decision {
            trace_id: span.trace_id,
            tenant_id: span.tenant_id,
            sampled: false,
            complete: false,
            root_present: span.parent_span_id.is_none(),
            completion: CompletionReason::OversizedSpan,
            span_count: 1,
            estimated_bytes: 0,
            winning_policy: None,
            policies: Vec::new(),
            reason: explanation,
            spans: None,
        }
    }

    fn late_span_decision(&self, span: Span) -> Decision {
        Decision {
            trace_id: span.trace_id,
            tenant_id: span.tenant_id,
            sampled: false,
            complete: false,
            root_present: span.parent_span_id.is_none(),
            completion: CompletionReason::LateSpanDropped,
            span_count: 1,
            estimated_bytes: 0,
            winning_policy: None,
            policies: Vec::new(),
            reason: "late span dropped because its trace was already finalized".into(),
            spans: None,
        }
    }

    fn remove_deadline(&mut self, key: &TraceKey, last_activity_ms: u64) {
        let deadline = last_activity_ms.saturating_add(self.config.trace_timeout_ms);
        self.deadlines.remove(&(deadline, key.clone()));
    }

    fn remember_closed(&mut self, key: TraceKey) {
        if self.config.max_closed_traces == 0 {
            return;
        }
        self.remove_closed(&key);
        self.closed.insert(key.clone(), ());
        self.closed_order.push_back(key);
        while self.closed_order.len() > self.config.max_closed_traces {
            if let Some(oldest) = self.closed_order.pop_front() {
                self.closed.remove(&oldest);
            }
        }
    }

    fn remove_closed(&mut self, key: &TraceKey) {
        self.closed.remove(key);
        self.closed_order.retain(|closed| closed != key);
    }

    fn refresh_buffer_metrics(&mut self) {
        self.metrics.buffered_traces = self.traces.len();
    }
}

struct Evaluation {
    matched: bool,
    explanation: String,
}

fn evaluate_policy(policy: &SamplingPolicy, spans: &[Span], trace_id: &str) -> Evaluation {
    match policy {
        SamplingPolicy::Error => {
            let matched = spans.iter().any(|span| span.status == SpanStatus::Error);
            Evaluation {
                matched,
                explanation: if matched {
                    "trace contains an error span".into()
                } else {
                    "trace contains no error span".into()
                },
            }
        }
        SamplingPolicy::Latency { min_ms } => {
            let earliest = spans
                .iter()
                .map(|span| span.timestamp_ms)
                .min()
                .unwrap_or(0);
            let latest_end = spans
                .iter()
                .map(|span| span.timestamp_ms.saturating_add(span.duration_ms))
                .max()
                .unwrap_or(earliest);
            let duration = latest_end.saturating_sub(earliest);
            let matched = duration >= *min_ms;
            Evaluation {
                matched,
                explanation: format!(
                    "trace duration {duration}ms compared with threshold {min_ms}ms"
                ),
            }
        }
        SamplingPolicy::Attribute { key, equals } => {
            let matched = spans.iter().any(|span| {
                span.attributes
                    .get(key)
                    .is_some_and(|value| value == equals)
            });
            Evaluation {
                matched,
                explanation: if matched {
                    format!("an attribute {key:?} matched the configured value")
                } else {
                    format!("no span attribute {key:?} matched the configured value")
                },
            }
        }
        SamplingPolicy::Probability { rate, seed } => {
            let score = probability_score(*seed, trace_id);
            let matched = score < *rate;
            Evaluation {
                matched,
                explanation: format!("stable score {score:.12} compared with rate {rate:.12}"),
            }
        }
        SamplingPolicy::Any { policies } | SamplingPolicy::All { policies } => {
            let is_any = matches!(policy, SamplingPolicy::Any { .. });
            let children = policies
                .iter()
                .map(|child| evaluate_policy(child, spans, trace_id))
                .collect::<Vec<_>>();
            let matched = if is_any {
                children.iter().any(|child| child.matched)
            } else {
                children.iter().all(|child| child.matched)
            };
            let connective = if is_any { "any" } else { "all" };
            let outcomes = children
                .iter()
                .map(|child| format!("{}: {}", child.matched, child.explanation))
                .collect::<Vec<_>>()
                .join("; ");
            Evaluation {
                matched,
                explanation: format!("{connective} composite matched={matched} [{outcomes}]"),
            }
        }
    }
}

fn probability_score(seed: u64, trace_id: &str) -> f64 {
    let mut hash = 0xcbf29ce484222325u64 ^ seed;
    for byte in trace_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58476d1ce4e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d049bb133111eb);
    hash ^= hash >> 31;
    (hash >> 11) as f64 / ((1u64 << 53) as f64)
}

fn completion_label(completion: CompletionReason) -> &'static str {
    match completion {
        CompletionReason::EndMarker => "trace completed",
        CompletionReason::Timeout => "trace timed out",
        CompletionReason::Evicted => "trace evicted for capacity",
        CompletionReason::Flush => "trace flushed",
        CompletionReason::OversizedSpan => "span exceeded capacity",
        CompletionReason::LateSpanDropped => "late span dropped",
    }
}

fn span_buffer_size(span: &Span) -> Result<usize, String> {
    let mut counter = ByteCounter::default();
    serde_json::to_writer(&mut counter, span)
        .map_err(|error| format!("could not estimate serialized span size: {error}"))?;
    let serialized = counter.0;
    let supplied = span
        .estimated_bytes
        .and_then(|bytes| usize::try_from(bytes).ok())
        .unwrap_or(0);
    Ok(serialized
        .max(supplied)
        .saturating_add(SPAN_OVERHEAD_BYTES)
        .saturating_add(span.span_id.len())
        .saturating_add(
            span.attributes
                .len()
                .saturating_mul(ATTRIBUTE_OVERHEAD_BYTES),
        ))
}

fn trace_overhead_bytes(key: &TraceKey) -> usize {
    TRACE_OVERHEAD_BYTES
        .saturating_add(key.trace_id.len().saturating_mul(2))
        .saturating_add(key.tenant_id.len().saturating_mul(2))
}

#[derive(Default)]
struct ByteCounter(usize);

impl Write for ByteCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn validate_config(config: &EngineConfig) -> Result<(), String> {
    if config.max_traces == 0 {
        return Err("max_traces must be positive".into());
    }
    if config.max_buffer_bytes <= TRACE_OVERHEAD_BYTES + SPAN_OVERHEAD_BYTES {
        return Err("max_buffer_bytes must fit at least one span and trace overhead".into());
    }
    if config.trace_timeout_ms == 0 {
        return Err("trace_timeout_ms must be positive".into());
    }
    let mut names = std::collections::HashSet::new();
    for named in &config.policies {
        if named.name.trim().is_empty() {
            return Err("policy names must not be empty".into());
        }
        if !names.insert(&named.name) {
            return Err(format!("policy name {:?} is duplicated", named.name));
        }
        validate_policy(&named.policy, 0)?;
    }
    for (tenant, budget) in &config.tenant_budgets {
        if tenant.trim().is_empty() {
            return Err("tenant budget keys must not be empty".into());
        }
        if budget.limit == 0 || budget.window_ms == 0 {
            return Err(format!(
                "tenant budget for {tenant:?} needs positive limit and window_ms"
            ));
        }
    }
    Ok(())
}

fn validate_policy(policy: &SamplingPolicy, depth: usize) -> Result<(), String> {
    if depth > MAX_POLICY_DEPTH {
        return Err(format!("policy nesting exceeds {MAX_POLICY_DEPTH}"));
    }
    match policy {
        SamplingPolicy::Latency { .. } | SamplingPolicy::Error => Ok(()),
        SamplingPolicy::Attribute { key, .. } if key.trim().is_empty() => {
            Err("attribute policy keys must not be empty".into())
        }
        SamplingPolicy::Attribute { .. } => Ok(()),
        SamplingPolicy::Probability { rate, .. }
            if !rate.is_finite() || !(0.0..=1.0).contains(rate) =>
        {
            Err("probability rate must be finite and between 0 and 1".into())
        }
        SamplingPolicy::Probability { .. } => Ok(()),
        SamplingPolicy::Any { policies } | SamplingPolicy::All { policies } => {
            if policies.is_empty() {
                return Err("composite policies must contain at least one child".into());
            }
            policies
                .iter()
                .try_for_each(|child| validate_policy(child, depth + 1))
        }
    }
}
