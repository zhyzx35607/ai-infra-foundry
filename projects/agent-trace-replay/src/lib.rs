//! Bounded JSONL ingestion, deterministic event replay, comparison, and export.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

pub const VERSION: u32 = 1;
pub const DEFAULT_MAX_LINE: usize = 1024 * 1024;
pub const DEFAULT_MAX_EVENTS: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventKind {
    Message {
        role: String,
        content: String,
    },
    ToolRequest {
        tool: String,
        input: Value,
        retry_of: Option<u64>,
    },
    ToolResult {
        request_seq: u64,
        output: Value,
        error: Option<String>,
    },
    Cancel {
        request_seq: u64,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub version: u32,
    pub run_id: String,
    pub seq: u64,
    #[serde(default)]
    pub parents: Vec<u64>,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceState {
    pub run_id: String,
    pub messages: Vec<Message>,
    pub tools: BTreeMap<u64, ToolCall>,
    pub cancelled: BTreeSet<u64>,
    pub event_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub seq: u64,
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub tool: String,
    pub input: Value,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub retry_of: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceError {
    pub line: usize,
    pub message: String,
}
impl std::fmt::Display for TraceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for TraceError {}

pub fn read_jsonl<R: BufRead>(
    reader: R,
    max_events: usize,
    max_line: usize,
) -> Result<Vec<Event>, TraceError> {
    let mut events = Vec::new();
    let mut reader = reader;
    let mut n = 0;
    loop {
        let bytes = read_bounded_line(&mut reader, max_line).map_err(|message| TraceError {
            line: n + 1,
            message,
        })?;
        let Some(bytes) = bytes else { break };
        n += 1;
        if bytes.is_empty() {
            continue;
        }
        let event: Event = serde_json::from_slice(&bytes).map_err(|e| TraceError {
            line: n,
            message: e.to_string(),
        })?;
        if events.len() >= max_events {
            return Err(TraceError {
                line: n,
                message: format!("event limit {max_events} exceeded"),
            });
        }
        events.push(event);
    }
    validate(&events)?;
    Ok(events)
}

fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let mut line = Vec::with_capacity(limit.min(8192));
    let mut oversized = false;
    let mut read_any = false;
    loop {
        let available = reader.fill_buf().map_err(|e| e.to_string())?;
        if available.is_empty() {
            return if read_any {
                if oversized {
                    Err(format!("line exceeds {limit} bytes"))
                } else {
                    Ok(Some(line))
                }
            } else {
                Ok(None)
            };
        }
        read_any = true;
        let take = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or(available.len(), |i| i + 1);
        let content_len = if available[take - 1] == b'\n' {
            take - 1
        } else {
            take
        };
        if !oversized && line.len().saturating_add(content_len) <= limit {
            line.extend_from_slice(&available[..content_len]);
        } else {
            oversized = true;
        }
        let complete = take <= available.len() && available.get(take - 1) == Some(&b'\n');
        reader.consume(take);
        if complete {
            return if oversized {
                Err(format!("line exceeds {limit} bytes"))
            } else {
                Ok(Some(line))
            };
        }
    }
}

pub fn validate(events: &[Event]) -> Result<(), TraceError> {
    if events.len() > DEFAULT_MAX_EVENTS {
        return Err(err(0, "event limit exceeded"));
    }
    let mut seen = BTreeSet::new();
    let mut outstanding = BTreeSet::new();
    let mut run: Option<&str> = None;
    for (i, e) in events.iter().enumerate() {
        let line = i + 1;
        if e.version != VERSION {
            return Err(err(line, format!("unsupported version {}", e.version)));
        }
        if e.run_id.is_empty() {
            return Err(err(line, "run_id must not be empty"));
        }
        if run.is_some_and(|r| r != e.run_id) {
            return Err(err(line, "run_id changed within trace"));
        }
        run = Some(&e.run_id);
        if e.seq != line as u64 {
            return Err(err(line, format!("expected seq {}, got {}", line, e.seq)));
        }
        if e.parents.iter().any(|p| *p >= e.seq) {
            return Err(err(line, "parent sequence must precede event"));
        }
        if e.parents.iter().any(|p| !seen.contains(p)) {
            return Err(err(line, "parent sequence does not exist"));
        }
        let causal = match &e.kind {
            EventKind::Message { role, .. } => {
                if role.is_empty() {
                    return Err(err(line, "message role must not be empty"));
                }
                None
            }
            EventKind::ToolRequest { tool, retry_of, .. } => {
                if tool.is_empty() {
                    return Err(err(line, "tool name must not be empty"));
                }
                if let Some(prev) = retry_of {
                    if !seen.contains(prev)
                        || !matches!(
                            events[*prev as usize - 1].kind,
                            EventKind::ToolRequest { .. }
                        )
                    {
                        return Err(err(line, "retry_of must reference an earlier tool request"));
                    }
                }
                None
            }
            EventKind::ToolResult { request_seq, .. } | EventKind::Cancel { request_seq, .. } => {
                if !outstanding.remove(request_seq) {
                    return Err(err(line, "request is unknown, completed, or cancelled"));
                }
                Some(*request_seq)
            }
        };
        if let Some(parent) = causal {
            if !e.parents.contains(&parent) {
                return Err(err(line, "request reference must also appear in parents"));
            }
        }
        if matches!(e.kind, EventKind::ToolRequest { .. }) {
            outstanding.insert(e.seq);
        }
        seen.insert(e.seq);
    }
    Ok(())
}

pub fn replay(events: &[Event]) -> Result<TraceState, TraceError> {
    validate(events)?;
    let run_id = events.first().map(|e| e.run_id.clone()).unwrap_or_default();
    let mut state = TraceState {
        run_id,
        messages: Vec::new(),
        tools: BTreeMap::new(),
        cancelled: BTreeSet::new(),
        event_count: 0,
    };
    for (i, e) in events.iter().enumerate() {
        match &e.kind {
            EventKind::Message { role, content } => state.messages.push(Message {
                seq: e.seq,
                role: role.clone(),
                content: content.clone(),
            }),
            EventKind::ToolRequest {
                tool,
                input,
                retry_of,
            } => {
                state.tools.insert(
                    e.seq,
                    ToolCall {
                        tool: tool.clone(),
                        input: input.clone(),
                        result: None,
                        error: None,
                        retry_of: *retry_of,
                    },
                );
            }
            EventKind::ToolResult {
                request_seq,
                output,
                error,
            } => {
                let call = state.tools.get_mut(request_seq).expect("validated request");
                call.result = Some(output.clone());
                call.error = error.clone();
            }
            EventKind::Cancel { request_seq, .. } => {
                state.cancelled.insert(*request_seq);
            }
        }
        state.event_count = i + 1;
    }
    Ok(state)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Divergence {
    pub seq: u64,
    pub field: String,
    pub left: Value,
    pub right: Value,
}

pub fn compare(left: &[Event], right: &[Event]) -> Result<Option<Divergence>, TraceError> {
    validate(left)?;
    validate(right)?;
    for i in 0..left.len().max(right.len()) {
        let l = left.get(i);
        let r = right.get(i);
        match (l, r) {
            (Some(a), Some(b)) if a == b => continue,
            (Some(a), Some(b)) => {
                let av = serde_json::to_value(a).unwrap_or(Value::Null);
                let bv = serde_json::to_value(b).unwrap_or(Value::Null);
                let field = first_field_difference(&av, &bv, "event");
                return Ok(Some(Divergence {
                    seq: (i + 1) as u64,
                    field,
                    left: av,
                    right: bv,
                }));
            }
            (a, b) => {
                return Ok(Some(Divergence {
                    seq: (i + 1) as u64,
                    field: "event.presence".into(),
                    left: a
                        .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
                        .unwrap_or(Value::Null),
                    right: b
                        .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
                        .unwrap_or(Value::Null),
                }))
            }
        }
    }
    Ok(None)
}

fn first_field_difference(a: &Value, b: &Value, path: &str) -> String {
    if let (Value::Object(am), Value::Object(bm)) = (a, b) {
        let keys: BTreeSet<_> = am.keys().chain(bm.keys()).collect();
        for key in keys {
            let av = am.get(key);
            let bv = bm.get(key);
            if av != bv {
                return match (av, bv) {
                    (Some(x), Some(y)) => first_field_difference(x, y, &format!("{path}.{key}")),
                    _ => format!("{path}.{key}"),
                };
            }
        }
    }
    path.to_string()
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub max_events: usize,
    pub max_payload_bytes: usize,
    pub redact: BTreeSet<String>,
}

pub fn export_slice<W: Write>(
    events: &[Event],
    from: u64,
    through: u64,
    options: &ExportOptions,
    mut out: W,
) -> Result<usize, TraceError> {
    validate(events)?;
    if from == 0 || through < from {
        return Err(err(0, "invalid slice range"));
    }
    let by_seq: BTreeMap<_, _> = events.iter().map(|e| (e.seq, e)).collect();
    let mut selected = BTreeSet::new();
    for e in events.iter().filter(|e| e.seq >= from && e.seq <= through) {
        selected.insert(e.seq);
        let mut stack = e.parents.clone();
        if let EventKind::ToolResult { request_seq, .. } | EventKind::Cancel { request_seq, .. } =
            e.kind
        {
            stack.push(request_seq);
        }
        while let Some(seq) = stack.pop() {
            if selected.insert(seq) {
                if let Some(parent) = by_seq.get(&seq) {
                    stack.extend(parent.parents.iter().copied());
                }
            }
        }
    }
    if selected.len() > options.max_events {
        return Err(err(0, "slice exceeds event limit"));
    }
    let mut written = 0;
    for seq in selected {
        let mut value =
            serde_json::to_value(by_seq[&seq]).map_err(|e| err(seq as usize, e.to_string()))?;
        redact_value(&mut value, &options.redact);
        if let Some(obj) = value.as_object_mut() {
            let kind = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if kind == "message" {
                truncate_field(obj, "content", options.max_payload_bytes);
            }
            if kind == "tool_request" {
                truncate_field(obj, "input", options.max_payload_bytes);
            }
            if kind == "tool_result" {
                truncate_field(obj, "output", options.max_payload_bytes);
            }
        }
        serde_json::to_writer(&mut out, &value).map_err(|e| err(seq as usize, e.to_string()))?;
        out.write_all(b"\n")
            .map_err(|e| err(seq as usize, e.to_string()))?;
        written += 1;
    }
    Ok(written)
}

fn redact_value(value: &mut Value, keys: &BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if keys.contains(k) {
                    *v = Value::String("[REDACTED]".into());
                } else {
                    redact_value(v, keys);
                }
            }
        }
        Value::Array(items) => {
            for v in items {
                redact_value(v, keys);
            }
        }
        _ => {}
    }
}
fn truncate_field(obj: &mut serde_json::Map<String, Value>, field: &str, max: usize) {
    if let Some(value) = obj.get_mut(field) {
        let bytes = serde_json::to_vec(value).map_or(0, |v| v.len());
        if bytes > max {
            *value = serde_json::json!({"truncated": true, "original_bytes": bytes});
        }
    }
}
fn err(line: usize, message: impl Into<String>) -> TraceError {
    TraceError {
        line,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trace(output: &str) -> Vec<Event> {
        let raw = format!(
            r#"{{"version":1,"run_id":"r","seq":1,"type":"tool_request","tool":"search","input":{{"q":"x"}}}}
{{"version":1,"run_id":"r","seq":2,"parents":[1],"type":"tool_result","request_seq":1,"output":{output}}}"#
        );
        read_jsonl(raw.as_bytes(), 10, 1000).unwrap()
    }
    #[test]
    fn replays_and_finds_first_result_field() {
        let a = trace(r#"{"n":1}"#);
        let b = trace(r#"{"n":2}"#);
        assert_eq!(compare(&a, &a).unwrap(), None);
        assert_eq!(compare(&a, &b).unwrap().unwrap().field, "event.output.n");
        assert_eq!(
            replay(&a).unwrap().tools[&1].result,
            Some(serde_json::json!({"n":1}))
        );
    }
    #[test]
    fn validates_order_and_exports_causal_redaction() {
        let a = trace(r#"{"secret":"s"}"#);
        let mut bad = a.clone();
        bad[1].seq = 3;
        assert!(validate(&bad).is_err());
        let mut red = BTreeSet::new();
        red.insert("secret".into());
        let mut bytes = Vec::new();
        export_slice(
            &a,
            2,
            2,
            &ExportOptions {
                max_events: 3,
                max_payload_bytes: 100,
                redact: red,
            },
            &mut bytes,
        )
        .unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("REDACTED"));
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn rejects_oversized_line_before_parsing() {
        let input = b"123456789\n";
        let error = read_jsonl(&input[..], 10, 8).unwrap_err();
        assert!(error.message.contains("exceeds 8 bytes"));
    }
}
