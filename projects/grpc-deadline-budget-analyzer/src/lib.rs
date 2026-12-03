use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    CallStart {
        trace_id: String,
        at_ns: u64,
        call_id: String,
        #[serde(default)]
        parent_call_id: Option<String>,
        service: String,
        method: String,
    },
    Attempt {
        trace_id: String,
        at_ns: u64,
        call_id: String,
        number: u32,
        #[serde(default)]
        timeout_ns: Option<u64>,
    },
    Completion {
        trace_id: String,
        at_ns: u64,
        call_id: String,
        status: GrpcStatus,
    },
    Deadline {
        trace_id: String,
        at_ns: u64,
        call_id: String,
        deadline_ns: u64,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GrpcStatus {
    Ok,
    Cancelled,
    Unknown,
    InvalidArgument,
    DeadlineExceeded,
    NotFound,
    AlreadyExists,
    PermissionDenied,
    ResourceExhausted,
    FailedPrecondition,
    Aborted,
    OutOfRange,
    Unauthenticated,
    Internal,
    Unavailable,
    DataLoss,
}

impl Event {
    fn trace_id(&self) -> &str {
        match self {
            Self::CallStart { trace_id, .. }
            | Self::Attempt { trace_id, .. }
            | Self::Completion { trace_id, .. }
            | Self::Deadline { trace_id, .. } => trace_id,
        }
    }

    fn call_id(&self) -> &str {
        match self {
            Self::CallStart { call_id, .. }
            | Self::Attempt { call_id, .. }
            | Self::Completion { call_id, .. }
            | Self::Deadline { call_id, .. } => call_id,
        }
    }

    fn at_ns(&self) -> u64 {
        match self {
            Self::CallStart { at_ns, .. }
            | Self::Attempt { at_ns, .. }
            | Self::Completion { at_ns, .. }
            | Self::Deadline { at_ns, .. } => *at_ns,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_traces: usize,
    pub max_total_events: usize,
    pub max_events_per_trace: usize,
    pub max_calls_per_trace: usize,
    pub max_depth: usize,
    pub max_fanout: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: 1024 * 1024,
            max_traces: 10_000,
            max_total_events: 1_000_000,
            max_events_per_trace: 100_000,
            max_calls_per_trace: 20_000,
            max_depth: 128,
            max_fanout: 32,
        }
    }
}

impl Limits {
    fn validate(self) -> Result<(), String> {
        if self.max_line_bytes == 0
            || self.max_traces == 0
            || self.max_total_events == 0
            || self.max_events_per_trace == 0
            || self.max_calls_per_trace == 0
            || self.max_depth == 0
            || self.max_fanout == 0
        {
            return Err("all analyzer limits must be positive".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub trace_id: String,
    pub call_id: Option<String>,
    pub at_ns: Option<u64>,
    pub remaining_budget_ns: Option<u64>,
    pub message: String,
    pub evidence_path: Vec<String>,
    pub related_call_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Summary {
    pub schema_version: u32,
    pub trace_count: usize,
    pub event_count: usize,
    pub call_count: usize,
    pub finding_count: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Analysis {
    pub summary: Summary,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Default)]
struct TraceBuffer {
    events: Vec<Event>,
    started_calls: BTreeSet<String>,
    last_at_ns: Option<u64>,
    truncated: bool,
}

#[derive(Debug)]
struct Call {
    parent_call_id: Option<String>,
    start_at_ns: u64,
    start_index: usize,
    service: String,
    method: String,
    deadline: Option<DeadlineEvent>,
    attempts: Vec<AttemptEvent>,
    completion: Option<CompletionEvent>,
    children: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy)]
struct DeadlineEvent {
    at_ns: u64,
    deadline_ns: u64,
    event_index: usize,
}

#[derive(Debug, Clone, Copy)]
struct AttemptEvent {
    at_ns: u64,
    number: u32,
    timeout_ns: Option<u64>,
    event_index: usize,
}

#[derive(Debug, Clone, Copy)]
struct CompletionEvent {
    at_ns: u64,
    status: GrpcStatus,
}

/// Parses bounded JSONL input, then analyzes each trace independently.
/// Event order is preserved so timestamp regressions remain visible.
pub fn analyze_jsonl<R: BufRead>(reader: R, limits: Limits) -> Result<Analysis, String> {
    limits.validate()?;
    let mut traces: BTreeMap<String, TraceBuffer> = BTreeMap::new();
    let mut findings = Vec::new();
    let mut total_events = 0usize;
    let mut line_number = 0usize;
    let mut reader = reader;
    let mut line = Vec::new();

    loop {
        line.clear();
        let bytes_read = read_bounded_line(&mut reader, &mut line, limits.max_line_bytes)
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        if bytes_read == 0 {
            break;
        }
        line_number += 1;
        let text = std::str::from_utf8(&line)
            .map_err(|error| format!("line {line_number}: input is not UTF-8: {error}"))?;
        if text.trim().is_empty() {
            continue;
        }
        let event: Event = serde_json::from_str(text)
            .map_err(|error| format!("line {line_number}: invalid event: {error}"))?;
        total_events = total_events
            .checked_add(1)
            .ok_or_else(|| "event count overflow".to_owned())?;
        if total_events > limits.max_total_events {
            return Err(format!(
                "input exceeds max_total_events ({})",
                limits.max_total_events
            ));
        }

        let trace_id = event.trace_id().to_owned();
        if !traces.contains_key(&trace_id) && traces.len() >= limits.max_traces {
            return Err(format!("input exceeds max_traces ({})", limits.max_traces));
        }
        let trace = traces.entry(trace_id.clone()).or_default();
        let at_ns = event.at_ns();
        if let Some(previous) = trace.last_at_ns {
            if at_ns < previous {
                findings.push(finding(
                    "non_monotonic_time",
                    &trace_id,
                    Some(event.call_id()),
                    Some(at_ns),
                    None,
                    format!("event timestamp {at_ns} precedes prior timestamp {previous}"),
                    vec![event.call_id().to_owned()],
                ));
            }
        }
        trace.last_at_ns = Some(at_ns);

        if trace.truncated {
            continue;
        }
        if trace.events.len() >= limits.max_events_per_trace {
            findings.push(finding(
                "trace_event_limit_exceeded",
                &trace_id,
                Some(event.call_id()),
                Some(at_ns),
                None,
                format!(
                    "trace exceeds max_events_per_trace ({})",
                    limits.max_events_per_trace
                ),
                vec![event.call_id().to_owned()],
            ));
            trace.truncated = true;
            continue;
        }
        if let Event::CallStart { call_id, .. } = &event {
            if !trace.started_calls.contains(call_id)
                && trace.started_calls.len() >= limits.max_calls_per_trace
            {
                findings.push(finding(
                    "trace_call_limit_exceeded",
                    &trace_id,
                    Some(call_id),
                    Some(at_ns),
                    None,
                    format!(
                        "trace exceeds max_calls_per_trace ({})",
                        limits.max_calls_per_trace
                    ),
                    vec![call_id.clone()],
                ));
                trace.truncated = true;
                continue;
            }
            trace.started_calls.insert(call_id.clone());
        }
        trace.events.push(event);
    }

    let mut call_count = 0usize;
    for (trace_id, trace) in &traces {
        let (calls, mut trace_findings) = analyze_trace(trace_id, &trace.events, limits);
        call_count += calls;
        findings.append(&mut trace_findings);
    }
    findings.sort_by(|left, right| {
        (
            &left.trace_id,
            &left.call_id,
            &left.code,
            left.at_ns,
            &left.message,
        )
            .cmp(&(
                &right.trace_id,
                &right.call_id,
                &right.code,
                right.at_ns,
                &right.message,
            ))
    });
    let summary = Summary {
        schema_version: 1,
        trace_count: traces.len(),
        event_count: total_events,
        call_count,
        finding_count: findings.len(),
    };
    Ok(Analysis { summary, findings })
}

fn analyze_trace(trace_id: &str, events: &[Event], limits: Limits) -> (usize, Vec<Finding>) {
    let mut findings = Vec::new();
    let mut calls: BTreeMap<String, Call> = BTreeMap::new();
    let mut completion_indices = BTreeMap::new();

    for (event_index, event) in events.iter().enumerate() {
        if let Event::CallStart {
            call_id,
            parent_call_id,
            at_ns,
            service,
            method,
            ..
        } = event
        {
            if call_id.is_empty() {
                findings.push(impossible(
                    trace_id,
                    call_id,
                    Some(*at_ns),
                    "call_id must not be empty",
                    vec![call_id.clone()],
                ));
                continue;
            }
            if calls.contains_key(call_id) {
                findings.push(impossible(
                    trace_id,
                    call_id,
                    Some(*at_ns),
                    "call has more than one call_start event",
                    evidence_path(call_id, &calls, limits.max_depth),
                ));
                continue;
            }
            calls.insert(
                call_id.clone(),
                Call {
                    parent_call_id: parent_call_id.clone(),
                    start_at_ns: *at_ns,
                    start_index: event_index,
                    service: service.clone(),
                    method: method.clone(),
                    deadline: None,
                    attempts: Vec::new(),
                    completion: None,
                    children: BTreeSet::new(),
                },
            );
        }
        if let Event::Completion { call_id, .. } = event {
            completion_indices
                .entry(call_id.clone())
                .or_insert(event_index);
        }
    }

    let mut parent_child_links = Vec::new();
    for (call_id, call) in &calls {
        if let Some(parent_id) = &call.parent_call_id {
            match calls.get(parent_id) {
                Some(parent) if parent.start_index < call.start_index => {
                    if parent.start_at_ns > call.start_at_ns {
                        findings.push(impossible(
                            trace_id,
                            call_id,
                            Some(call.start_at_ns),
                            "child starts before its parent",
                            evidence_path(call_id, &calls, limits.max_depth),
                        ));
                    } else if completion_indices
                        .get(parent_id)
                        .is_some_and(|index| *index < call.start_index)
                    {
                        findings.push(impossible(
                            trace_id,
                            call_id,
                            Some(call.start_at_ns),
                            "child starts after its parent completed",
                            evidence_path(call_id, &calls, limits.max_depth),
                        ));
                    }
                    parent_child_links.push((parent_id.clone(), call_id.clone()));
                }
                Some(_) => findings.push(impossible(
                    trace_id,
                    call_id,
                    Some(call.start_at_ns),
                    "parent call_start must precede child call_start",
                    evidence_path(call_id, &calls, limits.max_depth),
                )),
                None => findings.push(impossible(
                    trace_id,
                    call_id,
                    Some(call.start_at_ns),
                    format!("parent call {parent_id:?} has no call_start event"),
                    evidence_path(call_id, &calls, limits.max_depth),
                )),
            }
        }
    }
    for (parent_id, child_id) in parent_child_links {
        if let Some(parent) = calls.get_mut(&parent_id) {
            parent.children.insert(child_id);
        }
    }

    for (event_index, event) in events.iter().enumerate() {
        if matches!(event, Event::CallStart { .. }) {
            continue;
        }
        let call_id = event.call_id();
        let at_ns = event.at_ns();
        let Some(call) = calls.get(call_id) else {
            findings.push(impossible(
                trace_id,
                call_id,
                Some(at_ns),
                "event references a call with no call_start",
                vec![call_id.to_owned()],
            ));
            continue;
        };
        if event_index < call.start_index || at_ns < call.start_at_ns {
            findings.push(impossible(
                trace_id,
                call_id,
                Some(at_ns),
                "event occurs before its call_start",
                evidence_path(call_id, &calls, limits.max_depth),
            ));
            continue;
        }
        let first_completion = completion_indices.get(call_id).copied();
        if first_completion.is_some_and(|index| event_index > index)
            && !matches!(event, Event::Completion { .. })
        {
            findings.push(impossible(
                trace_id,
                call_id,
                Some(at_ns),
                "event occurs after call completion",
                evidence_path(call_id, &calls, limits.max_depth),
            ));
            continue;
        }

        match event {
            Event::Deadline { deadline_ns, .. } => {
                if call.deadline.is_some() {
                    findings.push(impossible(
                        trace_id,
                        call_id,
                        Some(at_ns),
                        "call has more than one deadline event",
                        evidence_path(call_id, &calls, limits.max_depth),
                    ));
                } else if *deadline_ns < at_ns {
                    findings.push(impossible(
                        trace_id,
                        call_id,
                        Some(at_ns),
                        "deadline is already expired when it is propagated",
                        evidence_path(call_id, &calls, limits.max_depth),
                    ));
                } else {
                    call_mut(&mut calls, call_id).deadline = Some(DeadlineEvent {
                        at_ns,
                        deadline_ns: *deadline_ns,
                        event_index,
                    });
                }
            }
            Event::Attempt {
                number, timeout_ns, ..
            } => {
                if first_completion.is_some_and(|index| event_index > index) {
                    findings.push(impossible(
                        trace_id,
                        call_id,
                        Some(at_ns),
                        "attempt occurs after call completion",
                        evidence_path(call_id, &calls, limits.max_depth),
                    ));
                } else {
                    call_mut(&mut calls, call_id).attempts.push(AttemptEvent {
                        at_ns,
                        number: *number,
                        timeout_ns: *timeout_ns,
                        event_index,
                    });
                }
            }
            Event::Completion { status, .. } => {
                if first_completion != Some(event_index) {
                    findings.push(impossible(
                        trace_id,
                        call_id,
                        Some(at_ns),
                        "call has more than one completion event",
                        evidence_path(call_id, &calls, limits.max_depth),
                    ));
                } else {
                    call_mut(&mut calls, call_id).completion = Some(CompletionEvent {
                        at_ns,
                        status: *status,
                    });
                }
            }
            Event::CallStart { .. } => unreachable!(),
        }
    }

    let mut ordered_ids: Vec<_> = calls.keys().cloned().collect();
    ordered_ids.sort_by_key(|id| calls[id].start_index);
    let mut effective_deadlines = BTreeMap::new();
    let mut depths = BTreeMap::new();
    for call_id in &ordered_ids {
        let call = &calls[call_id];
        let valid_parent = call.parent_call_id.as_ref().filter(|parent| {
            calls
                .get(*parent)
                .is_some_and(|parent_call| parent_call.start_index < call.start_index)
        });
        if let Some(parent_id) = valid_parent {
            let parent_deadline_event = calls.get(parent_id).and_then(|parent| parent.deadline);
            if parent_deadline_event.is_some_and(|deadline| {
                deadline.event_index > call.start_index || deadline.at_ns > call.start_at_ns
            }) {
                findings.push(impossible(
                    trace_id,
                    call_id,
                    Some(call.start_at_ns),
                    "parent deadline is set after child call_start",
                    evidence_path(call_id, &calls, limits.max_depth),
                ));
            }
        }
        let parent_deadline =
            valid_parent.and_then(|parent| effective_deadlines.get(parent).copied().flatten());
        let effective_deadline = call
            .deadline
            .map(|deadline| deadline.deadline_ns)
            .or(parent_deadline);
        effective_deadlines.insert(call_id.clone(), effective_deadline);
        let depth = valid_parent
            .and_then(|parent| depths.get(parent).copied())
            .map_or(0usize, |parent_depth| parent_depth + 1);
        depths.insert(call_id.clone(), depth);

        if depth > limits.max_depth {
            findings.push(finding(
                "trace_depth_limit_exceeded",
                trace_id,
                Some(call_id),
                Some(call.start_at_ns),
                effective_deadline.map(|deadline| deadline.saturating_sub(call.start_at_ns)),
                format!(
                    "call depth {depth} exceeds max_depth ({})",
                    limits.max_depth
                ),
                evidence_path(call_id, &calls, limits.max_depth),
            ));
        }

        if let Some(parent_id) = valid_parent {
            if let Some(parent_deadline) = parent_deadline {
                match call.deadline {
                    None => findings.push(finding(
                        "unpropagated_deadline",
                        trace_id,
                        Some(call_id),
                        Some(call.start_at_ns),
                        Some(parent_deadline.saturating_sub(call.start_at_ns)),
                        format!("child has no deadline event while parent {parent_id:?} has an effective deadline"),
                        evidence_path(call_id, &calls, limits.max_depth),
                    )),
                    Some(deadline) if deadline.deadline_ns > parent_deadline => {
                        findings.push(finding(
                            "deadline_amplification",
                            trace_id,
                            Some(call_id),
                            Some(deadline.at_ns),
                            Some(parent_deadline.saturating_sub(deadline.at_ns)),
                            format!(
                                "child deadline {} exceeds parent effective deadline {parent_deadline}",
                                deadline.deadline_ns
                            ),
                            evidence_path(call_id, &calls, limits.max_depth),
                        ));
                    }
                    Some(_) => {}
                }
            }
        }

        if let Some(deadline) = call.deadline {
            if call
                .attempts
                .iter()
                .any(|attempt| attempt.event_index < deadline.event_index)
            {
                findings.push(impossible(
                    trace_id,
                    call_id,
                    Some(deadline.at_ns),
                    "deadline event occurs after an attempt",
                    evidence_path(call_id, &calls, limits.max_depth),
                ));
            }
        }

        let mut previous_attempt_number = 0u32;
        for attempt in &call.attempts {
            let expected = previous_attempt_number.checked_add(1);
            if attempt.number == 0 || Some(attempt.number) != expected {
                findings.push(impossible(
                    trace_id,
                    call_id,
                    Some(attempt.at_ns),
                    format!(
                        "attempt numbers must be contiguous from 1, observed {} after {}",
                        attempt.number, previous_attempt_number
                    ),
                    evidence_path(call_id, &calls, limits.max_depth),
                ));
            }
            previous_attempt_number = attempt.number;
            if attempt.number > 1 {
                if let Some(deadline) = effective_deadline {
                    let remaining = deadline.saturating_sub(attempt.at_ns);
                    let started_after_deadline = attempt.at_ns > deadline;
                    let timeout_exceeds_budget = attempt
                        .timeout_ns
                        .is_some_and(|timeout| timeout > remaining);
                    if started_after_deadline || timeout_exceeds_budget {
                        let detail = if started_after_deadline {
                            format!(
                                "{} {} retry attempt {} starts after effective deadline {deadline}",
                                call.service, call.method, attempt.number
                            )
                        } else {
                            format!(
                                "{} {} retry attempt {} timeout {} exceeds remaining budget {remaining}",
                                call.service,
                                call.method,
                                attempt.number,
                                attempt.timeout_ns.unwrap_or_default()
                            )
                        };
                        findings.push(finding(
                            "over_budget_retry",
                            trace_id,
                            Some(call_id),
                            Some(attempt.at_ns),
                            Some(remaining),
                            detail,
                            evidence_path(call_id, &calls, limits.max_depth),
                        ));
                    }
                }
            }
        }

        if let (Some(completion), Some(deadline)) = (call.completion, effective_deadline) {
            if completion.at_ns > deadline {
                findings.push(finding(
                    "completion_after_deadline",
                    trace_id,
                    Some(call_id),
                    Some(completion.at_ns),
                    Some(deadline.saturating_sub(completion.at_ns)),
                    format!(
                        "{} {} completed with {:?} after effective deadline {deadline}",
                        call.service, call.method, completion.status
                    ),
                    evidence_path(call_id, &calls, limits.max_depth),
                ));
            }
        }

        if call.children.len() > limits.max_fanout {
            let mut fanout = finding(
                "excessive_fanout",
                trace_id,
                Some(call_id),
                Some(call.start_at_ns),
                effective_deadline.map(|deadline| deadline.saturating_sub(call.start_at_ns)),
                format!(
                    "{} direct child calls exceed max_fanout ({})",
                    call.children.len(),
                    limits.max_fanout
                ),
                evidence_path(call_id, &calls, limits.max_depth),
            );
            fanout.related_call_ids = call.children.iter().cloned().collect();
            findings.push(fanout);
        }
    }

    (calls.len(), findings)
}

fn call_mut<'a>(calls: &'a mut BTreeMap<String, Call>, call_id: &str) -> &'a mut Call {
    calls
        .get_mut(call_id)
        .expect("event references a call validated immediately beforehand")
}

fn evidence_path(call_id: &str, calls: &BTreeMap<String, Call>, max_depth: usize) -> Vec<String> {
    let mut path = vec![call_id.to_owned()];
    let mut cursor = calls
        .get(call_id)
        .and_then(|call| call.parent_call_id.as_deref());
    while let Some(parent_id) = cursor {
        if path.len() >= max_depth || path.iter().any(|part| part == parent_id) {
            break;
        }
        path.push(parent_id.to_owned());
        cursor = calls
            .get(parent_id)
            .and_then(|call| call.parent_call_id.as_deref());
    }
    path.reverse();
    path
}

fn finding(
    code: &str,
    trace_id: &str,
    call_id: Option<&str>,
    at_ns: Option<u64>,
    remaining_budget_ns: Option<u64>,
    message: String,
    evidence_path: Vec<String>,
) -> Finding {
    Finding {
        code: code.to_owned(),
        trace_id: trace_id.to_owned(),
        call_id: call_id.map(str::to_owned),
        at_ns,
        remaining_budget_ns,
        message,
        evidence_path,
        related_call_ids: Vec::new(),
    }
}

fn impossible(
    trace_id: &str,
    call_id: &str,
    at_ns: Option<u64>,
    message: impl Into<String>,
    evidence_path: Vec<String>,
) -> Finding {
    finding(
        "impossible_sequence",
        trace_id,
        Some(call_id),
        at_ns,
        None,
        message.into(),
        evidence_path,
    )
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    limit: usize,
) -> io::Result<usize> {
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(total);
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let chunk_len = newline.map_or(available.len(), |index| index + 1);
        let Some(new_total) = total.checked_add(chunk_len).filter(|size| *size <= limit) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("JSONL line exceeds max_line_bytes ({limit})"),
            ));
        };
        line.extend_from_slice(&available[..chunk_len]);
        reader.consume(chunk_len);
        total = new_total;
        if newline.is_some() {
            return Ok(total);
        }
    }
}
