use std::collections::BTreeMap;

const TRACE_OVERHEAD_BYTES: usize = 128;
const SPAN_OVERHEAD_BYTES: usize = 64;

#[derive(Debug, Clone)]
pub struct Config {
    pub max_traces: usize,
    pub max_buffered_bytes: usize,
    pub max_spans_per_trace: usize,
    pub idle_timeout_ms: u64,
    pub keep_errors: bool,
    pub latency_threshold_ms: Option<u64>,
    pub attributes: BTreeMap<String, String>,
    pub sample_rate: f64,
    pub seed: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_traces: 10_000,
            max_buffered_bytes: 64 * 1024 * 1024,
            max_spans_per_trace: 1_000,
            idle_timeout_ms: 5_000,
            keep_errors: true,
            latency_threshold_ms: None,
            attributes: BTreeMap::new(),
            sample_rate: 0.0,
            seed: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub event_time_ms: u64,
    pub status: u32,
    pub attributes: BTreeMap<String, String>,
}

impl Span {
    /// Parses one JSON object from the replay format. Unknown fields are parsed
    /// and discarded, while known fields are strictly type-checked.
    pub fn from_json(line: &str) -> Result<Self, String> {
        let mut parser = JsonParser::new(line);
        let value = parser.parse_value()?;
        parser.skip_whitespace();
        if parser.position != parser.input.len() {
            return Err("unexpected data after JSON value".into());
        }
        let JsonValue::Object(mut fields) = value else {
            return Err("span record must be a JSON object".into());
        };

        let trace_id = take_string(&mut fields, "trace_id")?;
        let span_id = take_string(&mut fields, "span_id")?;
        let parent_span_id = match fields.remove("parent_span_id") {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::String(value)) => Some(value),
            Some(_) => return Err("parent_span_id must be a string or null".into()),
        };
        let start_ms = take_u64(&mut fields, "start_ms")?;
        let end_ms = take_u64(&mut fields, "end_ms")?;
        let event_time_ms = take_u64(&mut fields, "event_time_ms")?;
        let status = match fields.remove("status") {
            None => 0,
            Some(JsonValue::Number(value)) => value
                .parse::<u32>()
                .map_err(|_| "status must be a nonnegative 32-bit integer".to_string())?,
            Some(_) => return Err("status must be a nonnegative 32-bit integer".into()),
        };
        let attributes = match fields.remove("attributes") {
            None => BTreeMap::new(),
            Some(JsonValue::Object(values)) => values
                .into_iter()
                .map(|(key, value)| match value {
                    JsonValue::String(value) => Ok((key, value)),
                    _ => Err(format!("attribute {key:?} must have a string value")),
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?,
            Some(_) => return Err("attributes must be a JSON object of strings".into()),
        };

        let span = Self {
            trace_id,
            span_id,
            parent_span_id,
            start_ms,
            end_ms,
            event_time_ms,
            status,
            attributes,
        };
        validate_span(&span)?;
        Ok(span)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDecision {
    pub policy: String,
    pub matched: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub trace_id: String,
    pub keep: bool,
    pub reason: String,
    pub span_count: usize,
    pub incomplete: bool,
    pub policies: Vec<PolicyDecision>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub received_spans: u64,
    pub retained_traces: u64,
    pub dropped_traces: u64,
    pub memory_pressure_evictions: u64,
    pub buffered_traces: usize,
    pub buffered_bytes: usize,
}

#[derive(Debug)]
struct TraceState {
    spans: Vec<Span>,
    last_seen_ms: u64,
    first_seen_ms: u64,
    accounted_bytes: usize,
}

#[derive(Debug)]
pub struct Sampler {
    config: Config,
    traces: BTreeMap<String, TraceState>,
    stats: Stats,
    clock_ms: u64,
    finished: bool,
}

impl Sampler {
    pub fn new(config: Config) -> Result<Self, String> {
        if config.max_traces == 0 {
            return Err("max_traces must be positive".into());
        }
        if config.max_buffered_bytes == 0 {
            return Err("max_buffered_bytes must be positive".into());
        }
        if config.max_spans_per_trace == 0 {
            return Err("max_spans_per_trace must be positive".into());
        }
        if config.idle_timeout_ms == 0 {
            return Err("idle_timeout_ms must be positive".into());
        }
        if !config.sample_rate.is_finite() || !(0.0..=1.0).contains(&config.sample_rate) {
            return Err("sample_rate must be finite and between 0 and 1".into());
        }
        Ok(Self {
            config,
            traces: BTreeMap::new(),
            stats: Stats::default(),
            clock_ms: 0,
            finished: false,
        })
    }

    /// Adds one span after expiring traces whose idle deadline has been reached.
    /// The returned decisions are traces closed by timeout or memory/span limits.
    pub fn ingest(&mut self, span: Span) -> Result<Vec<Decision>, String> {
        if self.finished {
            return Err("sampler is finished".into());
        }
        validate_span(&span)?;
        self.stats.received_spans = self.stats.received_spans.saturating_add(1);
        self.clock_ms = self.clock_ms.max(span.event_time_ms);
        let mut decisions = self.expire_at(self.clock_ms);

        let span_bytes = accounted_span_bytes(&span)?;
        let trace_id = span.trace_id.clone();
        if span_bytes
            .checked_add(TRACE_OVERHEAD_BYTES)
            .is_none_or(|bytes| bytes > self.config.max_buffered_bytes)
        {
            if let Some(mut state) = self.traces.remove(&trace_id) {
                self.stats.buffered_bytes = self
                    .stats
                    .buffered_bytes
                    .saturating_sub(state.accounted_bytes);
                state.spans.push(span);
                let mut dropped =
                    self.make_decision(&trace_id, &state, "trace_exceeds_buffer_limit", true);
                dropped.keep = false;
                dropped.reason = "trace_exceeds_buffer_limit:policy_drop".into();
                self.record_closed(&dropped);
                decisions.push(dropped);
            } else {
                decisions.push(self.reject_span(span, "span_exceeds_buffer_limit", true));
            }
            return Ok(decisions);
        }

        if let Some(existing) = self.traces.get(&trace_id) {
            if existing.spans.len() >= self.config.max_spans_per_trace {
                let Some(mut state) = self.traces.remove(&trace_id) else {
                    return Err("trace disappeared during admission".into());
                };
                self.stats.buffered_bytes = self
                    .stats
                    .buffered_bytes
                    .saturating_sub(state.accounted_bytes);
                state.spans.push(span);
                let mut dropped =
                    self.make_decision(&trace_id, &state, "span_limit_exceeded", true);
                dropped.keep = false;
                dropped.reason = "span_limit_exceeded:policy_drop".into();
                self.record_closed(&dropped);
                decisions.push(dropped);
                return Ok(decisions);
            }
        }

        if let Some(existing) = self.traces.get(&trace_id) {
            if existing
                .accounted_bytes
                .checked_add(span_bytes)
                .is_none_or(|size| size > self.config.max_buffered_bytes)
            {
                let Some(mut state) = self.traces.remove(&trace_id) else {
                    return Err("trace disappeared during admission".into());
                };
                self.stats.buffered_bytes = self
                    .stats
                    .buffered_bytes
                    .saturating_sub(state.accounted_bytes);
                state.spans.push(span);
                let mut dropped =
                    self.make_decision(&trace_id, &state, "trace_exceeds_buffer_limit", true);
                dropped.keep = false;
                dropped.reason = "trace_exceeds_buffer_limit:policy_drop".into();
                self.record_closed(&dropped);
                decisions.push(dropped);
                return Ok(decisions);
            }
        }

        loop {
            let existing = self.traces.get(&trace_id);
            let is_new = existing.is_none();
            let required_bytes = match existing {
                Some(state) => state.accounted_bytes.checked_add(span_bytes),
                None => TRACE_OVERHEAD_BYTES.checked_add(span_bytes),
            }
            .ok_or_else(|| "buffer size accounting overflow".to_string())?;
            let trace_count_full = is_new && self.traces.len() >= self.config.max_traces;
            let bytes_full = self
                .stats
                .buffered_bytes
                .checked_add(if is_new { required_bytes } else { span_bytes })
                .is_none_or(|bytes| bytes > self.config.max_buffered_bytes);
            if !trace_count_full && !bytes_full {
                break;
            }

            if let Some(oldest_id) = self.oldest_trace_id() {
                let Some(mut state) = self.traces.remove(&oldest_id) else {
                    return Err("oldest trace disappeared during admission".into());
                };
                self.stats.buffered_bytes = self
                    .stats
                    .buffered_bytes
                    .saturating_sub(state.accounted_bytes);
                self.stats.memory_pressure_evictions =
                    self.stats.memory_pressure_evictions.saturating_add(1);
                if oldest_id == trace_id {
                    state.spans.push(span);
                    let mut dropped =
                        self.make_decision(&oldest_id, &state, "memory_pressure_eviction", true);
                    dropped.keep = false;
                    dropped.reason = "memory_pressure_eviction:policy_drop".into();
                    self.record_closed(&dropped);
                    decisions.push(dropped);
                    return Ok(decisions);
                }
                decisions.push(self.close_state(
                    &oldest_id,
                    &state,
                    "memory_pressure_eviction",
                    true,
                ));
            } else {
                decisions.push(self.reject_span(span, "span_exceeds_buffer_limit", true));
                return Ok(decisions);
            }
        }

        let starts_trace = !self.traces.contains_key(&trace_id);
        if let Some(state) = self.traces.get_mut(&trace_id) {
            state.last_seen_ms = self.clock_ms;
            state.accounted_bytes = state
                .accounted_bytes
                .checked_add(span_bytes)
                .ok_or_else(|| "trace size accounting overflow".to_string())?;
            state.spans.push(span);
        } else {
            let accounted_bytes = TRACE_OVERHEAD_BYTES
                .checked_add(span_bytes)
                .ok_or_else(|| "trace size accounting overflow".to_string())?;
            self.traces.insert(
                trace_id.clone(),
                TraceState {
                    spans: vec![span],
                    first_seen_ms: self.clock_ms,
                    last_seen_ms: self.clock_ms,
                    accounted_bytes,
                },
            );
        }
        self.stats.buffered_traces = self.traces.len();
        self.stats.buffered_bytes = self
            .stats
            .buffered_bytes
            .checked_add(span_bytes)
            .and_then(|bytes| {
                bytes.checked_add(if starts_trace {
                    TRACE_OVERHEAD_BYTES
                } else {
                    0
                })
            })
            .ok_or_else(|| "buffer size accounting overflow".to_string())?;
        Ok(decisions)
    }

    /// Advances the monotonic event-time clock and closes traces idle for at least
    /// `idle_timeout_ms`. A timeout evaluates only spans observed so far.
    pub fn advance_time(&mut self, now_ms: u64) -> Vec<Decision> {
        if self.finished {
            return Vec::new();
        }
        self.clock_ms = self.clock_ms.max(now_ms);
        self.expire_at(self.clock_ms)
    }

    /// Closes all remaining traces in trace-ID order. These are partial at end of input.
    pub fn finish(&mut self) -> Vec<Decision> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let pending = std::mem::take(&mut self.traces);
        let mut decisions = Vec::with_capacity(pending.len());
        for (trace_id, state) in pending {
            decisions.push(self.close_state(&trace_id, &state, "end_of_input", true));
        }
        self.stats.buffered_traces = 0;
        self.stats.buffered_bytes = 0;
        decisions
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    fn expire_at(&mut self, now_ms: u64) -> Vec<Decision> {
        let mut expired: Vec<(String, u64)> = self
            .traces
            .iter()
            .filter(|(_, state)| {
                now_ms.saturating_sub(state.last_seen_ms) >= self.config.idle_timeout_ms
            })
            .map(|(trace_id, state)| (trace_id.clone(), state.last_seen_ms))
            .collect();
        expired.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let mut decisions = Vec::with_capacity(expired.len());
        for (trace_id, _) in expired {
            if let Some(state) = self.traces.remove(&trace_id) {
                self.stats.buffered_bytes = self
                    .stats
                    .buffered_bytes
                    .saturating_sub(state.accounted_bytes);
                decisions.push(self.close_state(&trace_id, &state, "idle_timeout", true));
            }
        }
        self.sync_gauges();
        decisions
    }

    fn oldest_trace_id(&self) -> Option<String> {
        self.traces
            .iter()
            .min_by(|(id_a, state_a), (id_b, state_b)| {
                state_a
                    .first_seen_ms
                    .cmp(&state_b.first_seen_ms)
                    .then_with(|| id_a.cmp(id_b))
            })
            .map(|(trace_id, _)| trace_id.clone())
    }

    fn reject_span(&mut self, span: Span, trigger: &str, incomplete: bool) -> Decision {
        let state = TraceState {
            spans: vec![span.clone()],
            first_seen_ms: span.event_time_ms,
            last_seen_ms: span.event_time_ms,
            accounted_bytes: 0,
        };
        let mut decision = self.make_decision(&span.trace_id, &state, trigger, incomplete);
        decision.keep = false;
        decision.reason = format!("{trigger}:policy_drop");
        self.record_closed(&decision);
        decision
    }

    fn close_state(
        &mut self,
        trace_id: &str,
        state: &TraceState,
        trigger: &str,
        incomplete: bool,
    ) -> Decision {
        let mut decision = self.make_decision(trace_id, state, trigger, incomplete);
        // Forced closures still honor higher-priority retention policies.
        if trigger == "span_limit_exceeded" || trigger == "span_exceeds_buffer_limit" {
            decision.keep = false;
            decision.reason = format!("{trigger}:policy_drop");
        }
        self.record_closed(&decision);
        decision
    }

    fn make_decision(
        &self,
        trace_id: &str,
        state: &TraceState,
        trigger: &str,
        incomplete: bool,
    ) -> Decision {
        let mut policies = Vec::with_capacity(4);
        let has_error = state.spans.iter().any(|span| span.status == 2);
        policies.push(PolicyDecision {
            policy: "error".into(),
            matched: self.config.keep_errors && has_error,
            reason: if !self.config.keep_errors {
                "disabled".into()
            } else if has_error {
                "error_status_present".into()
            } else {
                "no_error_status".into()
            },
        });

        let trace_start = state
            .spans
            .iter()
            .map(|span| span.start_ms)
            .min()
            .unwrap_or(0);
        let trace_end = state
            .spans
            .iter()
            .map(|span| span.end_ms)
            .max()
            .unwrap_or(0);
        let trace_latency = trace_end.saturating_sub(trace_start);
        let latency_match = self
            .config
            .latency_threshold_ms
            .is_some_and(|threshold| trace_latency >= threshold);
        policies.push(PolicyDecision {
            policy: "latency".into(),
            matched: latency_match,
            reason: match self.config.latency_threshold_ms {
                None => "disabled".into(),
                Some(threshold) if latency_match => {
                    format!("trace_duration_ms_{trace_latency}_meets_{threshold}")
                }
                Some(threshold) => {
                    format!("trace_duration_ms_{trace_latency}_below_{threshold}")
                }
            },
        });

        let matched_attribute = self.config.attributes.iter().find(|(key, expected)| {
            state.spans.iter().any(|span| {
                span.attributes
                    .get(*key)
                    .is_some_and(|value| value == *expected)
            })
        });
        policies.push(PolicyDecision {
            policy: "attributes".into(),
            matched: matched_attribute.is_some(),
            reason: match matched_attribute {
                Some((key, value)) => format!("matched_{key}={value}"),
                None if self.config.attributes.is_empty() => "disabled".into(),
                None => "no_matching_attribute".into(),
            },
        });

        let sampled = sample_trace(&self.config, trace_id);
        policies.push(PolicyDecision {
            policy: "probabilistic".into(),
            matched: sampled,
            reason: if sampled {
                "fallback_sampled_in".into()
            } else {
                "fallback_sampled_out".into()
            },
        });

        let selected = policies.iter().find(|policy| policy.matched);
        let keep = selected.is_some();
        let outcome = match selected {
            Some(policy) => format!("policy_keep:{}", policy.policy),
            None => "policy_drop".into(),
        };
        let reason = format!("{trigger}:{outcome}");
        Decision {
            trace_id: trace_id.to_owned(),
            keep,
            reason,
            span_count: state.spans.len(),
            incomplete,
            policies,
        }
    }

    fn record_closed(&mut self, decision: &Decision) {
        if decision.keep {
            self.stats.retained_traces = self.stats.retained_traces.saturating_add(1);
        } else {
            self.stats.dropped_traces = self.stats.dropped_traces.saturating_add(1);
        }
        self.sync_gauges();
    }

    fn sync_gauges(&mut self) {
        self.stats.buffered_traces = self.traces.len();
        self.stats.buffered_bytes = self
            .traces
            .values()
            .map(|state| state.accounted_bytes)
            .sum();
    }
}

fn validate_span(span: &Span) -> Result<(), String> {
    validate_hex_id(&span.trace_id, 32, "trace_id")?;
    validate_hex_id(&span.span_id, 16, "span_id")?;
    if let Some(parent_id) = &span.parent_span_id {
        validate_hex_id(parent_id, 16, "parent_span_id")?;
    }
    if span.end_ms < span.start_ms {
        return Err("end_ms must be greater than or equal to start_ms".into());
    }
    Ok(())
}

fn take_string(fields: &mut BTreeMap<String, JsonValue>, name: &str) -> Result<String, String> {
    match fields.remove(name) {
        Some(JsonValue::String(value)) => Ok(value),
        None => Err(format!("missing required field {name}")),
        Some(_) => Err(format!("{name} must be a string")),
    }
}

fn take_u64(fields: &mut BTreeMap<String, JsonValue>, name: &str) -> Result<u64, String> {
    match fields.remove(name) {
        Some(JsonValue::Number(value)) => value
            .parse::<u64>()
            .map_err(|_| format!("{name} must be a nonnegative 64-bit integer")),
        None => Err(format!("missing required field {name}")),
        Some(_) => Err(format!("{name} must be a nonnegative 64-bit integer")),
    }
}

#[derive(Debug)]
enum JsonValue {
    Object(BTreeMap<String, JsonValue>),
    Array,
    String(String),
    Number(String),
    Boolean,
    Null,
}

struct JsonParser<'a> {
    input: &'a str,
    position: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, position: 0 }
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.parse_value_at_depth(0)
    }

    fn parse_value_at_depth(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > 128 {
            return Err("JSON nesting exceeds 128 levels".into());
        }
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1).map(JsonValue::Object),
            Some(b'[') => self.parse_array(depth + 1).map(|()| JsonValue::Array),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b't') => {
                self.consume_literal("true")?;
                Ok(JsonValue::Boolean)
            }
            Some(b'f') => {
                self.consume_literal("false")?;
                Ok(JsonValue::Boolean)
            }
            Some(b'n') => {
                self.consume_literal("null")?;
                Ok(JsonValue::Null)
            }
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonValue::Number),
            Some(_) => Err(format!("invalid JSON value at byte {}", self.position)),
            None => Err("unexpected end of JSON input".into()),
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<BTreeMap<String, JsonValue>, String> {
        self.expect_byte(b'{')?;
        self.skip_whitespace();
        let mut fields = BTreeMap::new();
        if self.consume_byte(b'}') {
            return Ok(fields);
        }
        loop {
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err(format!(
                    "expected JSON object key at byte {}",
                    self.position
                ));
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            self.expect_byte(b':')?;
            let value = self.parse_value_at_depth(depth)?;
            if fields.insert(key.clone(), value).is_some() {
                return Err(format!("duplicate JSON object key {key:?}"));
            }
            self.skip_whitespace();
            if self.consume_byte(b'}') {
                return Ok(fields);
            }
            self.expect_byte(b',')?;
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<(), String> {
        self.expect_byte(b'[')?;
        self.skip_whitespace();
        if self.consume_byte(b']') {
            return Ok(());
        }
        loop {
            self.parse_value_at_depth(depth)?;
            self.skip_whitespace();
            if self.consume_byte(b']') {
                return Ok(());
            }
            self.expect_byte(b',')?;
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect_byte(b'"')?;
        let mut result = String::new();
        let mut run_start = self.position;
        loop {
            match self.peek() {
                Some(b'"') => {
                    result.push_str(&self.input[run_start..self.position]);
                    self.position += 1;
                    return Ok(result);
                }
                Some(b'\\') => {
                    result.push_str(&self.input[run_start..self.position]);
                    self.position += 1;
                    let escaped = self
                        .next_byte()
                        .ok_or_else(|| "unterminated JSON escape".to_string())?;
                    match escaped {
                        b'"' => result.push('"'),
                        b'\\' => result.push('\\'),
                        b'/' => result.push('/'),
                        b'b' => result.push('\u{0008}'),
                        b'f' => result.push('\u{000c}'),
                        b'n' => result.push('\n'),
                        b'r' => result.push('\r'),
                        b't' => result.push('\t'),
                        b'u' => {
                            let first = self.parse_hex_quad()?;
                            let scalar = if (0xd800..=0xdbff).contains(&first) {
                                if self.next_byte() != Some(b'\\') || self.next_byte() != Some(b'u')
                                {
                                    return Err("high surrogate is missing a low surrogate".into());
                                }
                                let second = self.parse_hex_quad()?;
                                if !(0xdc00..=0xdfff).contains(&second) {
                                    return Err("invalid low surrogate".into());
                                }
                                0x10000
                                    + (((u32::from(first) - 0xd800) << 10)
                                        | (u32::from(second) - 0xdc00))
                            } else if (0xdc00..=0xdfff).contains(&first) {
                                return Err("unexpected low surrogate".into());
                            } else {
                                u32::from(first)
                            };
                            result.push(
                                char::from_u32(scalar)
                                    .ok_or_else(|| "invalid Unicode escape".to_string())?,
                            );
                        }
                        _ => return Err("invalid JSON escape".into()),
                    }
                    run_start = self.position;
                }
                Some(byte) if byte < 0x20 => {
                    return Err("unescaped control byte in JSON string".into());
                }
                Some(_) => self.position += 1,
                None => return Err("unterminated JSON string".into()),
            }
        }
    }

    fn parse_hex_quad(&mut self) -> Result<u16, String> {
        let end = self
            .position
            .checked_add(4)
            .ok_or_else(|| "invalid Unicode escape".to_string())?;
        let digits = self
            .input
            .get(self.position..end)
            .ok_or_else(|| "short Unicode escape".to_string())?;
        let value =
            u16::from_str_radix(digits, 16).map_err(|_| "invalid Unicode escape".to_string())?;
        self.position = end;
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.position;
        self.consume_byte(b'-');
        match self.peek() {
            Some(b'0') => {
                self.position += 1;
                if self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                    return Err("leading zero in JSON number".into());
                }
            }
            Some(b'1'..=b'9') => {
                self.position += 1;
                while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                    self.position += 1;
                }
            }
            _ => return Err(format!("invalid JSON number at byte {start}")),
        }
        if self.consume_byte(b'.') {
            let fraction_start = self.position;
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.position += 1;
            }
            if fraction_start == self.position {
                return Err("JSON number fraction requires digits".into());
            }
        }
        if self.peek().is_some_and(|byte| byte == b'e' || byte == b'E') {
            self.position += 1;
            if self.peek().is_some_and(|byte| byte == b'+' || byte == b'-') {
                self.position += 1;
            }
            let exponent_start = self.position;
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.position += 1;
            }
            if exponent_start == self.position {
                return Err("JSON number exponent requires digits".into());
            }
        }
        Ok(self.input[start..self.position].to_owned())
    }

    fn consume_literal(&mut self, expected: &str) -> Result<(), String> {
        if self.input[self.position..].starts_with(expected) {
            self.position += expected.len();
            Ok(())
        } else {
            Err(format!("invalid JSON literal at byte {}", self.position))
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), String> {
        if self.consume_byte(expected) {
            Ok(())
        } else {
            Err(format!(
                "expected {:?} at byte {}",
                expected as char, self.position
            ))
        }
    }

    fn consume_byte(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn next_byte(&mut self) -> Option<u8> {
        let value = self.peek()?;
        self.position += 1;
        Some(value)
    }

    fn peek(&self) -> Option<u8> {
        self.input.as_bytes().get(self.position).copied()
    }

    fn skip_whitespace(&mut self) {
        while self
            .peek()
            .is_some_and(|byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
        {
            self.position += 1;
        }
    }
}

fn validate_hex_id(value: &str, expected_len: usize, name: &str) -> Result<(), String> {
    if value.len() != expected_len || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!(
            "{name} must be {expected_len} hexadecimal characters"
        ));
    }
    Ok(())
}

fn accounted_span_bytes(span: &Span) -> Result<usize, String> {
    let mut size = SPAN_OVERHEAD_BYTES
        .checked_add(span.trace_id.len())
        .and_then(|bytes| bytes.checked_add(span.span_id.len()))
        .and_then(|bytes| bytes.checked_add(8 * 3 + 4))
        .ok_or_else(|| "span size accounting overflow".to_string())?;
    if let Some(parent_span_id) = &span.parent_span_id {
        size = size
            .checked_add(parent_span_id.len())
            .and_then(|bytes| bytes.checked_add(16))
            .ok_or_else(|| "span size accounting overflow".to_string())?;
    }
    for (key, value) in &span.attributes {
        size = size
            .checked_add(32)
            .and_then(|bytes| bytes.checked_add(key.len()))
            .and_then(|bytes| bytes.checked_add(value.len()))
            .ok_or_else(|| "span size accounting overflow".to_string())?;
    }
    Ok(size)
}

fn sample_trace(config: &Config, trace_id: &str) -> bool {
    if config.sample_rate <= 0.0 {
        return false;
    }
    if config.sample_rate >= 1.0 {
        return true;
    }
    let mut hash = 0xcbf29ce484222325_u64 ^ config.seed;
    for byte in trace_id.bytes() {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash as f64) < config.sample_rate * (u64::MAX as f64)
}
