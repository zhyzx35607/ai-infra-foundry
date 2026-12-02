use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Span {
    pub trace_id: String,
    pub span_id: String,
    #[serde(default)]
    pub start_time_unix_nano: u64,
    #[serde(default)]
    pub end_time_unix_nano: u64,
    #[serde(default, deserialize_with = "deserialize_status")]
    pub status: String,
    #[serde(default)]
    pub attributes: BTreeMap<String, Value>,
    #[serde(default)]
    pub sampled_end: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Policy {
    Error,
    Latency { min_ms: u64 },
    Attribute { key: String, equals: Value },
    Probabilistic { rate: f64, seed: u64 },
    Any { policies: Vec<Policy> },
    All { policies: Vec<Policy> },
}

#[derive(Clone, Debug, Deserialize)]
pub struct NamedPolicy { pub name: String, pub policy: Policy }

#[derive(Clone, Debug, Deserialize)]
pub struct Config {
    pub policies: Vec<NamedPolicy>,
    pub max_traces: usize,
    pub max_buffer_bytes: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Explanation {
    pub trace_id: String,
    pub complete: bool,
    pub span_count: usize,
    pub retained: bool,
    pub matched_policies: Vec<String>,
    pub reason: String,
}

#[derive(Default, Debug, Serialize)]
pub struct Counters {
    pub incomplete_traces: usize,
    pub evictions: usize,
    pub policy_matches: usize,
    pub peak_buffer_bytes: usize,
}

#[derive(Default)]
struct Trace { spans: Vec<Span>, bytes: usize, order: u64 }

pub struct Engine {
    config: Config,
    traces: HashMap<String, Trace>,
    used_bytes: usize,
    sequence: u64,
    pub counters: Counters,
}

impl Engine {
    pub fn new(config: Config) -> Result<Self, String> {
        if config.max_traces == 0 || config.max_buffer_bytes == 0 { return Err("memory limits must be positive".into()); }
        for p in &config.policies { validate_policy(&p.policy)?; }
        Ok(Self { config, traces: HashMap::new(), used_bytes: 0, sequence: 0, counters: Counters::default() })
    }

    pub fn ingest(&mut self, span: Span) -> Vec<Explanation> {
        let mut decisions = Vec::new();
        let size = serde_json::to_vec(&span).map_or(0, |v| v.len());
        if size > self.config.max_buffer_bytes { self.counters.incomplete_traces += 1; return vec![self.explain_single(span, false)]; }
        if !self.traces.contains_key(&span.trace_id) {
            while self.traces.len() >= self.config.max_traces || self.used_bytes.saturating_add(size) > self.config.max_buffer_bytes {
                if !self.evict_oldest_except(&span.trace_id, &mut decisions) { break; }
            }
            self.sequence += 1;
            self.traces.insert(span.trace_id.clone(), Trace { order: self.sequence, ..Trace::default() });
        } else {
            while self.used_bytes.saturating_add(size) > self.config.max_buffer_bytes {
                if !self.evict_oldest_except(&span.trace_id, &mut decisions) { break; }
            }
        }
        let trace = self.traces.entry(span.trace_id.clone()).or_default();
        trace.bytes += size;
        self.used_bytes += size;
        let complete = span.sampled_end;
        trace.spans.push(span.clone());
        self.counters.peak_buffer_bytes = self.counters.peak_buffer_bytes.max(self.used_bytes);
        if complete {
            let trace = self.traces.remove(&span.trace_id).expect("inserted trace");
            self.used_bytes -= trace.bytes;
            decisions.push(self.evaluate(&span.trace_id, &trace.spans, true));
        }
        decisions
    }

    pub fn finish(&mut self) -> Vec<Explanation> {
        let mut traces: Vec<_> = self.traces.drain().collect();
        traces.sort_by_key(|(_, t)| t.order);
        self.used_bytes = 0;
        self.counters.incomplete_traces += traces.len();
        traces.into_iter().map(|(id, t)| self.evaluate(&id, &t.spans, false)).collect()
    }
    pub fn buffered_traces(&self) -> usize { self.traces.len() }
    pub fn buffered_bytes(&self) -> usize { self.used_bytes }

    fn evict_oldest_except(&mut self, id: &str, decisions: &mut Vec<Explanation>) -> bool {
        let key = self.traces.iter().filter(|(k, _)| k.as_str() != id).min_by_key(|(_, t)| t.order).map(|(k, _)| k.clone());
        if let Some(key) = key { let t = self.traces.remove(&key).unwrap(); self.used_bytes -= t.bytes; self.counters.evictions += 1; self.counters.incomplete_traces += 1; decisions.push(self.evaluate(&key, &t.spans, false)); true } else { false }
    }
    fn explain_single(&mut self, span: Span, complete: bool) -> Explanation { let id = span.trace_id.clone(); self.evaluate(&id, &[span], complete) }
    fn evaluate(&mut self, id: &str, spans: &[Span], complete: bool) -> Explanation {
        let mut matched = Vec::new();
        for p in &self.config.policies { if eval(&p.policy, id, spans) { matched.push(p.name.clone()); } }
        self.counters.policy_matches += matched.len();
        Explanation { trace_id: id.into(), complete, span_count: spans.len(), retained: complete && !matched.is_empty(), reason: if !complete { format!("incomplete trace, matched {}", if matched.is_empty() { "no policy".into() } else { matched.join(", ") }) } else if matched.is_empty() { "no policy matched".into() } else { format!("matched {}", matched.join(", ")) }, matched_policies: matched }
    }
}

fn validate_policy(p: &Policy) -> Result<(), String> { match p {
    Policy::Probabilistic { rate, .. } if !rate.is_finite() || !(0.0..=1.0).contains(rate) => Err("probabilistic rate must be between 0 and 1".into()),
    Policy::Any { policies } | Policy::All { policies } => { for p in policies { validate_policy(p)?; } Ok(()) }, _ => Ok(())
} }
fn eval(p: &Policy, id: &str, spans: &[Span]) -> bool { match p {
    Policy::Error => spans.iter().any(|s| s.status.eq_ignore_ascii_case("error") || s.status == "2" || s.status == "STATUS_CODE_ERROR"),
    Policy::Latency { min_ms } => spans.iter().map(|s| s.end_time_unix_nano.saturating_sub(s.start_time_unix_nano)).max().unwrap_or(0) / 1_000_000 >= *min_ms,
    Policy::Attribute { key, equals } => spans.iter().any(|s| s.attributes.get(key) == Some(equals)),
    Policy::Probabilistic { rate, seed } => (hash_trace(id, *seed) as f64 / u64::MAX as f64) < *rate,
    Policy::Any { policies } => policies.iter().any(|p| eval(p, id, spans)),
    Policy::All { policies } => !policies.is_empty() && policies.iter().all(|p| eval(p, id, spans)),
} }
fn hash_trace(id: &str, seed: u64) -> u64 { let mut h = 0xcbf29ce484222325u64 ^ seed; for b in id.bytes() { h ^= u64::from(b); h = h.wrapping_mul(0x100000001b3); } h }

/// Accept a single OTLP ExportTraceServiceRequest JSON object or a normalized span record.
pub fn parse_spans(value: &Value) -> Result<Vec<Span>, String> {
    if let Some(array) = value.as_array() { return array.iter().map(parse_normalized).collect(); }
    if value.get("trace_id").is_some() { return Ok(vec![parse_normalized(value)?]); }
    if value.get("traceId").is_some() {
        let envelope = serde_json::json!({"resourceSpans":[{"scopeSpans":[{"spans":[value]}]}]});
        return parse_spans(&envelope);
    }
    let resource_spans = value.get("resourceSpans").and_then(Value::as_array).ok_or("expected OTLP resourceSpans")?;
    let mut spans = Vec::new();
    for resource in resource_spans { for scope in resource.get("scopeSpans").or_else(|| resource.get("instrumentationLibrarySpans")).and_then(Value::as_array).ok_or("expected scopeSpans")? {
        for raw in scope.get("spans").and_then(Value::as_array).ok_or("expected spans")? {
            let mut obj = raw.clone();
            let map = obj.as_object_mut().ok_or("span must be object")?;
            let trace_id = map.remove("traceId").and_then(|v| v.as_str().map(str::to_owned)).ok_or("missing traceId")?;
            let span_id = map.remove("spanId").and_then(|v| v.as_str().map(str::to_owned)).ok_or("missing spanId")?;
            let start_time = parse_u64(map.remove("startTimeUnixNano"))?;
            let end_time = parse_u64(map.remove("endTimeUnixNano"))?;
            map.insert("trace_id".into(), Value::String(trace_id));
            map.insert("span_id".into(), Value::String(span_id));
            map.insert("start_time_unix_nano".into(), start_time);
            map.insert("end_time_unix_nano".into(), end_time);
            let status = map.remove("status").and_then(|v| v.get("code").cloned()).unwrap_or(Value::Null);
            map.insert("status".into(), Value::String(if status == 2 { "error" } else { "ok" }.into()));
            if let Some(sampled_end) = map.remove("sampledEnd") { map.insert("sampled_end".into(), sampled_end); }
            let attrs = map.remove("attributes").and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let mut parsed: BTreeMap<String, Value> = BTreeMap::new();
            for a in attrs { if let (Some(k), Some(v)) = (a.get("key").and_then(Value::as_str), a.get("value")) { parsed.insert(k.into(), otlp_value(v)); } }
            map.insert("attributes".into(), serde_json::to_value(parsed).unwrap());
            spans.push(parse_normalized(&obj)?);
        }
    }}
    Ok(spans)
}
fn parse_u64(v: Option<Value>) -> Result<Value, String> { match v { Some(Value::String(s)) => s.parse::<u64>().map(Value::from).map_err(|_| "invalid OTLP timestamp".into()), Some(v) => Ok(v), None => Err("missing OTLP timestamp".into()) } }
fn otlp_value(v: &Value) -> Value { for key in ["stringValue", "boolValue", "intValue", "doubleValue"] { if let Some(x) = v.get(key) { return x.clone(); } } v.clone() }
fn parse_normalized(v: &Value) -> Result<Span, String> { serde_json::from_value(v.clone()).map_err(|e| format!("invalid span: {e}")) }
fn deserialize_status<'de, D>(deserializer: D) -> Result<String, D::Error> where D: serde::Deserializer<'de> {
    let value = Value::deserialize(deserializer)?;
    Ok(match value { Value::String(s) => s, Value::Number(n) => n.to_string(), Value::Object(o) => o.get("code").and_then(Value::as_u64).map_or_else(String::new, |code| if code == 2 { "error".into() } else { "ok".into() }), _ => String::new() })
}
