use serde::Deserialize;
use std::io::{BufRead, BufReader, Read};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub schema_version: u32,
    pub timestamp_ns: u64,
    pub thread_id: u64,
    pub event: EventKind,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    ThreadStart,
    ThreadEnd,
    Acquire,
    Release,
    Runnable,
    Scheduled,
    Blocked,
}

#[derive(Debug)]
pub struct ParseOutput {
    pub events: Vec<Event>,
    pub diagnostics: Vec<String>,
    pub bytes_read: usize,
}

/// Parse bounded JSONL records; input overflow and reader errors are returned.
///
/// # Errors
/// Returns an error on an I/O failure or either configured limit being exceeded.
pub fn parse<R: Read>(reader: R, max_bytes: usize, max_events: usize) -> Result<ParseOutput, String> {
    let mut input = BufReader::new(reader).take(max_bytes.saturating_add(1) as u64);
    let mut line = String::new();
    let mut events = Vec::new();
    let mut diagnostics = Vec::new();
    let mut bytes_read = 0usize;
    loop {
        line.clear();
        let n = input.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 { break; }
        bytes_read = bytes_read.saturating_add(n);
        if bytes_read > max_bytes { return Err(format!("input exceeds max_bytes ({max_bytes})")); }
        if events.len() >= max_events { return Err(format!("event count exceeds max_events ({max_events})")); }
        match serde_json::from_str::<Event>(&line) {
            Ok(event) if event.schema_version == SCHEMA_VERSION => events.push(event),
            Ok(event) => diagnostics.push(format!("unsupported schema_version {}", event.schema_version)),
            Err(error) => diagnostics.push(format!("line {}: {error}", events.len() + diagnostics.len() + 1)),
        }
    }
    Ok(ParseOutput { events, diagnostics, bytes_read })
}
