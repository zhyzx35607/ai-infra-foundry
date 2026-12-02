use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_record_bytes: usize,
    pub max_events: usize,
    pub max_nesting: usize,
    pub max_diagnostics: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_record_bytes: 1_048_576,
            max_events: 500_000,
            max_nesting: 64,
            max_diagnostics: 1_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub kind: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct KernelSummary {
    pub name: String,
    pub count: usize,
    pub total_duration_us: f64,
    pub max_duration_us: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct IntervalSummary {
    pub start_us: f64,
    pub end_us: f64,
    pub name: String,
    pub pid: i64,
    pub tid: i64,
    pub process_name: String,
    pub thread_name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub records: usize,
    pub events: usize,
    pub intervals: usize,
    pub diagnostics: Vec<Diagnostic>,
    pub diagnostics_dropped: usize,
    pub kernels: Vec<KernelSummary>,
    pub overlap: OverlapSummary,
    pub critical_path_us: f64,
    pub critical_path: Vec<IntervalSummary>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct OverlapSummary {
    pub overlapping_time_us: f64,
    pub peak_concurrency: usize,
    pub busy_time_us: f64,
}

#[derive(Clone)]
struct Event {
    name: String,
    pid: i64,
    tid: i64,
    process_name: String,
    thread_name: String,
    start: f64,
    end: f64,
}

struct DiagnosticCollector {
    items: Vec<Diagnostic>,
    limit: usize,
    dropped: usize,
}

impl DiagnosticCollector {
    fn new(limit: usize) -> Self {
        Self {
            items: Vec::with_capacity(limit.min(1_000)),
            limit,
            dropped: 0,
        }
    }

    fn push(&mut self, diagnostic: Diagnostic) {
        if self.items.len() < self.limit {
            self.items.push(diagnostic);
        } else {
            self.dropped += 1;
        }
    }
}

pub fn analyze<R: BufRead>(reader: R, limits: &Limits) -> Report {
    analyze_with_unit(reader, limits, 1.0)
}

/// `timestamp_scale` converts input timestamps to microseconds. Chrome Trace Event
/// timestamps are microseconds by default, so the normal scale is 1.0.
pub fn analyze_with_unit<R: BufRead>(
    mut reader: R,
    limits: &Limits,
    timestamp_scale: f64,
) -> Report {
    let mut line_buf = Vec::new();
    let mut diagnostics = DiagnosticCollector::new(limits.max_diagnostics);
    let mut events = Vec::<Event>::new();
    let mut aggregates: BTreeMap<String, (usize, f64, f64)> = BTreeMap::new();
    let mut open: HashMap<(i64, i64, String, String), Vec<f64>> = HashMap::new();
    let mut process_names = HashMap::<i64, String>::new();
    let mut thread_names = HashMap::<(i64, i64), String>::new();
    let mut line = 0usize;
    let mut records = 0usize;
    let mut event_count = 0usize;
    loop {
        line_buf.clear();
        match read_limited_line(&mut reader, &mut line_buf, limits.max_record_bytes) {
            Ok(None) => break,
            Ok(Some(false)) => {}
            Ok(Some(true)) => {
                line += 1;
                diagnostics.push(diag(
                    line,
                    "record_too_large",
                    format!("record exceeds {} bytes", limits.max_record_bytes),
                ));
                continue;
            }
            Err(error) => {
                diagnostics.push(diag(line + 1, "io_error", error.to_string()));
                break;
            }
        }
        line += 1;
        let trimmed = line_buf.strip_suffix(b"\n").unwrap_or(&line_buf);
        let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
        if trimmed.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        records += 1;
        let value: Value = match serde_json::from_slice(trimmed) {
            Ok(value) => value,
            Err(error) => {
                diagnostics.push(diag(line, "malformed_json", error.to_string()));
                continue;
            }
        };
        if nesting_exceeds(&value, limits.max_nesting) {
            diagnostics.push(diag(
                line,
                "nesting_limit",
                format!("JSON nesting exceeds {}", limits.max_nesting),
            ));
            continue;
        }
        let Some(obj) = value.as_object() else {
            diagnostics.push(diag(line, "invalid_record", "record must be a JSON object"));
            continue;
        };
        if let Some(phase) = obj.get("ph").and_then(Value::as_str) {
            if event_count >= limits.max_events {
                diagnostics.push(diag(
                    line,
                    "event_limit",
                    format!("event limit {} reached", limits.max_events),
                ));
                break;
            }
            event_count += 1;
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>")
                .to_owned();
            let cat = obj
                .get("cat")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let pid = int_field(obj.get("pid"));
            let tid = int_field(obj.get("tid"));
            if phase == "M" {
                let metadata_name = obj
                    .get("args")
                    .and_then(Value::as_object)
                    .and_then(|args| args.get("name"))
                    .and_then(Value::as_str);
                match (obj.get("name").and_then(Value::as_str), metadata_name) {
                    (Some("process_name"), Some(value)) => {
                        process_names.insert(pid, value.to_owned());
                    }
                    (Some("thread_name"), Some(value)) => {
                        thread_names.insert((pid, tid), value.to_owned());
                    }
                    (Some(name), _) => diagnostics.push(diag(
                        line,
                        "invalid_metadata",
                        format!("metadata {name} requires args.name"),
                    )),
                    _ => diagnostics.push(diag(
                        line,
                        "invalid_metadata",
                        "metadata event requires name",
                    )),
                }
                continue;
            }
            let Some(ts) = obj
                .get("ts")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
            else {
                diagnostics.push(diag(
                    line,
                    "invalid_timestamp",
                    "event timestamp must be finite numeric",
                ));
                continue;
            };
            let ts = ts * timestamp_scale;
            if !ts.is_finite() {
                diagnostics.push(diag(
                    line,
                    "invalid_timestamp",
                    "timestamp overflows after unit normalization",
                ));
                continue;
            }
            match phase {
                "X" => {
                    let Some(dur) = obj
                        .get("dur")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= 0.0)
                    else {
                        diagnostics.push(diag(
                            line,
                            "invalid_duration",
                            "complete event duration must be finite and nonnegative",
                        ));
                        continue;
                    };
                    let end = ts + dur * timestamp_scale;
                    if !end.is_finite() {
                        diagnostics.push(diag(
                            line,
                            "invalid_duration",
                            "event end overflows after unit normalization",
                        ));
                        continue;
                    }
                    add_event(&mut events, &mut aggregates, name, pid, tid, ts, end);
                }
                "B" => open.entry((pid, tid, name, cat)).or_default().push(ts),
                "E" => {
                    let key = (pid, tid, name.clone(), cat.clone());
                    if let Some(starts) = open.get_mut(&key) {
                        if let Some(start) = starts.pop() {
                            if starts.is_empty() {
                                open.remove(&key);
                            }
                            if ts < start {
                                diagnostics.push(diag(
                                    line,
                                    "negative_duration",
                                    "end precedes begin",
                                ));
                            } else {
                                add_event(&mut events, &mut aggregates, name, pid, tid, start, ts);
                            }
                        }
                    } else {
                        diagnostics.push(diag(
                            line,
                            "unmatched_end",
                            format!("no matching begin for {name}"),
                        ));
                    }
                }
                _ => diagnostics.push(diag(
                    line,
                    "unsupported_phase",
                    format!("phase {phase} is not an interval event"),
                )),
            }
        }
    }
    for ((_, _, name, _), starts) in open {
        for _ in starts {
            diagnostics.push(diag(
                line,
                "unmatched_begin",
                format!("no matching end for {name}"),
            ));
        }
    }
    for event in &mut events {
        event.process_name = process_names.get(&event.pid).cloned().unwrap_or_default();
        event.thread_name = thread_names
            .get(&(event.pid, event.tid))
            .cloned()
            .unwrap_or_default();
    }
    events.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then(a.end.total_cmp(&b.end))
            .then(a.pid.cmp(&b.pid))
            .then(a.tid.cmp(&b.tid))
            .then(a.name.cmp(&b.name))
    });
    let kernels = aggregates
        .into_iter()
        .map(|(name, (count, total, max))| KernelSummary {
            name,
            count,
            total_duration_us: total,
            max_duration_us: max,
        })
        .collect();
    let overlap = overlap(&events);
    let (critical_path_us, critical_path) = critical_path(&events);
    Report {
        records,
        events: event_count,
        intervals: events.len(),
        diagnostics: diagnostics.items,
        diagnostics_dropped: diagnostics.dropped,
        kernels,
        overlap,
        critical_path_us,
        critical_path,
    }
}

fn diag(line: usize, kind: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        line,
        kind: kind.into(),
        message: message.into(),
    }
}
fn read_limited_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    limit: usize,
) -> io::Result<Option<bool>> {
    let mut total = 0usize;
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok((total != 0).then_some(oversized));
        }
        let end = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |position| position + 1);
        let chunk = &available[..end];
        total = total.saturating_add(chunk.len());
        if total <= limit {
            line.extend_from_slice(chunk);
        } else {
            oversized = true;
        }
        let has_newline = chunk.last() == Some(&b'\n');
        reader.consume(end);
        if has_newline {
            return Ok(Some(oversized));
        }
    }
}
fn int_field(value: Option<&Value>) -> i64 {
    value.and_then(Value::as_i64).unwrap_or(0)
}
fn add_event(
    events: &mut Vec<Event>,
    aggregates: &mut BTreeMap<String, (usize, f64, f64)>,
    name: String,
    pid: i64,
    tid: i64,
    start: f64,
    end: f64,
) {
    let duration = end - start;
    let entry = aggregates.entry(name.clone()).or_default();
    entry.0 += 1;
    entry.1 += duration;
    entry.2 = entry.2.max(duration);
    events.push(Event {
        name,
        pid,
        tid,
        process_name: String::new(),
        thread_name: String::new(),
        start,
        end,
    });
}
fn nesting_exceeds(root: &Value, limit: usize) -> bool {
    let mut stack = vec![(root, 1usize)];
    while let Some((value, depth)) = stack.pop() {
        if depth > limit {
            return true;
        }
        match value {
            Value::Array(items) => stack.extend(items.iter().map(|v| (v, depth + 1))),
            Value::Object(items) => stack.extend(items.values().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    false
}
fn overlap(events: &[Event]) -> OverlapSummary {
    let mut points = Vec::with_capacity(events.len() * 2);
    for event in events {
        if event.end > event.start {
            points.push((event.start, 1i32));
            points.push((event.end, -1));
        }
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let (mut active, mut peak, mut busy, mut overlapped, mut prior) =
        (0i32, 0usize, 0.0, 0.0, None);
    for (time, change) in points {
        if let Some(prev) = prior {
            let span: f64 = time - prev;
            if active > 0 {
                busy += span;
            }
            if active > 1 {
                overlapped += span;
            }
        }
        active += change;
        peak = peak.max(active.max(0) as usize);
        prior = Some(time);
    }
    OverlapSummary {
        overlapping_time_us: overlapped,
        peak_concurrency: peak,
        busy_time_us: busy,
    }
}
fn critical_path(events: &[Event]) -> (f64, Vec<IntervalSummary>) {
    if events.is_empty() {
        return (0.0, Vec::new());
    }
    let mut ends: Vec<f64> = events.iter().map(|event| event.end).collect();
    ends.sort_by(f64::total_cmp);
    ends.dedup_by(|left, right| left.total_cmp(right).is_eq());
    let mut tree = vec![None; ends.len() + 1];
    let mut best = vec![0.0; events.len()];
    let mut previous = vec![None; events.len()];
    for (i, event) in events.iter().enumerate() {
        let prefix = ends.partition_point(|end| *end <= event.start);
        let mut cursor = prefix;
        let mut predecessor = None;
        while cursor > 0 {
            if let Some(candidate) = tree[cursor] {
                if predecessor.is_none_or(|current: usize| is_better(candidate, current, &best)) {
                    predecessor = Some(candidate);
                }
            }
            cursor &= cursor - 1;
        }
        let duration = event.end - event.start;
        best[i] = duration + predecessor.map_or(0.0, |index| best[index]);
        previous[i] = predecessor;
        let position = ends
            .binary_search_by(|end| end.total_cmp(&event.end))
            .expect("event end exists")
            + 1;
        let mut cursor = position;
        while cursor < tree.len() {
            if tree[cursor].is_none_or(|current| is_better(i, current, &best)) {
                tree[cursor] = Some(i);
            }
            cursor += cursor.isolate_lowest_one();
        }
    }
    let mut index = 0;
    for candidate in 1..events.len() {
        if is_better(candidate, index, &best) {
            index = candidate;
        }
    }
    let total = best[index];
    let mut chain = Vec::new();
    loop {
        let e = &events[index];
        chain.push(IntervalSummary {
            start_us: e.start,
            end_us: e.end,
            name: e.name.clone(),
            pid: e.pid,
            tid: e.tid,
            process_name: e.process_name.clone(),
            thread_name: e.thread_name.clone(),
        });
        if let Some(prev) = previous[index] {
            index = prev;
        } else {
            break;
        }
    }
    chain.reverse();
    (total, chain)
}
fn is_better(candidate: usize, current: usize, scores: &[f64]) -> bool {
    scores[candidate] > scores[current]
        || (scores[candidate] == scores[current] && candidate < current)
}
