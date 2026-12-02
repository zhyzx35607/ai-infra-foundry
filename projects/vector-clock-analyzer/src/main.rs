use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use vector_clock_analyzer::{
    analyze, Event, VectorClock, DEFAULT_MAX_NODES, DEFAULT_MAX_NODE_ID_BYTES,
};
#[derive(Serialize)]
struct Output<'a> {
    analysis: &'a vector_clock_analyzer::Analysis,
    diagnostics: &'a [Diagnostic],
}
#[derive(Serialize)]
struct Diagnostic {
    line: usize,
    kind: String,
    message: String,
}
#[derive(Clone, Copy)]
struct Limits {
    events: usize,
    nodes: usize,
    bytes: usize,
    record_bytes: usize,
}
#[derive(Deserialize)]
struct InputEvent {
    id: String,
    node: String,
    clock: BTreeMap<String, u64>,
    #[serde(default)]
    operation: Option<vector_clock_analyzer::Operation>,
    #[serde(default)]
    resource: Option<String>,
    #[serde(default)]
    source: Option<String>,
}
fn main() {
    if let Err(error) = run() {
        eprintln!("vector-clock-analyzer: {error}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let limits = parse_limits()?;
    let mut input = Vec::new();
    io::stdin()
        .take(limits.bytes.saturating_add(1) as u64)
        .read_to_end(&mut input)?;
    if input.len() > limits.bytes {
        return Err(format!("input exceeds byte limit {}", limits.bytes).into());
    }
    let text = std::str::from_utf8(&input)?;
    let limits = Limits {
        events: limits.events.min(2_000),
        ..limits
    };
    let (mut events, mut diagnostics) = (Vec::new(), Vec::new());
    let (mut ids, mut nodes) = (BTreeSet::new(), BTreeSet::new());
    for (line_number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if line.len() > limits.record_bytes {
            diagnostics.push(diag(
                line_number + 1,
                "record_limit",
                format!("record exceeds byte limit {}", limits.record_bytes),
            ));
            continue;
        }
        if events.len() + diagnostics.len() >= limits.events {
            diagnostics.push(Diagnostic {
                line: line_number + 1,
                kind: "event_limit".into(),
                message: format!(
                    "event limit {} exceeded; remaining records skipped",
                    limits.events
                ),
            });
            break;
        }
        let parsed: InputEvent = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => {
                diagnostics.push(Diagnostic {
                    line: line_number + 1,
                    kind: "malformed_record".into(),
                    message: error.to_string(),
                });
                continue;
            }
        };
        if parsed.id.is_empty() {
            diagnostics.push(diag(
                line_number + 1,
                "invalid_event",
                "event id must not be empty",
            ));
            continue;
        }
        if parsed.node.is_empty()
            || parsed.node.len() > DEFAULT_MAX_NODE_ID_BYTES
            || parsed.node.chars().any(char::is_control)
        {
            diagnostics.push(diag(line_number + 1, "invalid_node", "invalid event node"));
            continue;
        }
        if parsed
            .clock
            .keys()
            .any(|node| node.len() > DEFAULT_MAX_NODE_ID_BYTES)
        {
            diagnostics.push(diag(
                line_number + 1,
                "invalid_clock",
                format!("clock node identifier exceeds byte limit {DEFAULT_MAX_NODE_ID_BYTES}"),
            ));
            continue;
        }
        if ids.contains(&parsed.id) {
            diagnostics.push(diag(
                line_number + 1,
                "duplicate_id",
                format!("duplicate event id {:?}", parsed.id),
            ));
            continue;
        }
        if parsed.clock.get(&parsed.node).copied().unwrap_or(0) == 0 {
            diagnostics.push(diag(
                line_number + 1,
                "inconsistent_clock",
                format!(
                    "clock has no positive component for event node {:?}",
                    parsed.node
                ),
            ));
            continue;
        }
        let mut candidate = nodes.clone();
        candidate.insert(parsed.node.clone());
        candidate.extend(parsed.clock.keys().cloned());
        if candidate.len() > limits.nodes {
            diagnostics.push(diag(
                line_number + 1,
                "participant_limit",
                format!("participant limit {} exceeded", limits.nodes),
            ));
            continue;
        }
        let clock = match VectorClock::new(parsed.clock, limits.nodes) {
            Ok(clock) => clock,
            Err(error) => {
                diagnostics.push(diag(line_number + 1, "invalid_clock", error.to_string()));
                continue;
            }
        };
        nodes = candidate;
        ids.insert(parsed.id.clone());
        events.push(Event {
            id: parsed.id,
            node: parsed.node,
            clock,
            operation: parsed.operation,
            resource: parsed.resource,
            source: parsed.source,
        });
    }
    diagnostics.sort_by_key(|d| d.line);
    let result = analyze(&events);
    println!(
        "{}",
        serde_json::to_string(&Output {
            analysis: &result,
            diagnostics: &diagnostics
        })?
    );
    Ok(())
}
fn diag(line: usize, kind: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        line,
        kind: kind.into(),
        message: message.into(),
    }
}
fn parse_limits() -> Result<Limits, Box<dyn std::error::Error>> {
    let mut limits = Limits {
        events: 100_000,
        nodes: DEFAULT_MAX_NODES,
        bytes: 64 * 1024 * 1024,
        record_bytes: 1024 * 1024,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let raw = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?;
        let value: usize = raw
            .parse()
            .map_err(|_| format!("invalid value for {arg}: {raw}"))?;
        if value == 0 {
            return Err(format!("{arg} must be greater than zero").into());
        }
        match arg.as_str() {
            "--max-events" => limits.events = value,
            "--max-nodes" => limits.nodes = value,
            "--max-bytes" => limits.bytes = value,
            "--max-record-bytes" => limits.record_bytes = value,
            _ => return Err(format!("unknown argument {arg:?}").into()),
        }
    }
    Ok(limits)
}
