use serde::Deserialize;
use std::io::{BufRead, BufReader, Read};

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_RECORD_BYTES: usize = 64 * 1024;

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

/// Reads bounded JSONL records, retaining valid events and explaining every dropped record.
///
/// # Errors
/// Returns an error when reading the input fails.
#[allow(clippy::too_many_lines)]
pub fn parse<R: Read>(
    reader: R,
    max_bytes: usize,
    max_events: usize,
) -> Result<ParseOutput, String> {
    let mut input = BufReader::new(reader);
    let mut line = Vec::new();
    let mut events = Vec::new();
    let mut diagnostics = Vec::new();
    let mut bytes_read = 0usize;
    let mut line_number = 0usize;
    let mut previous_timestamp = None;
    loop {
        line.clear();
        // Consume one byte at a time into a fixed-size record buffer. `read_until`
        // is convenient but can allocate an unbounded amount for a hostile line.
        let mut ended = false;
        while line.len() <= DEFAULT_MAX_RECORD_BYTES {
            let available = input.fill_buf().map_err(|e| e.to_string())?;
            if available.is_empty() {
                ended = true;
                break;
            }
            let take = available
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(available.len(), |index| index + 1);
            let allowed = take.min(max_bytes.saturating_sub(bytes_read));
            if allowed == 0 {
                diagnostics.push(format!("input_truncated: max_bytes {max_bytes} reached"));
                return Ok(ParseOutput {
                    events,
                    diagnostics,
                    bytes_read,
                });
            }
            line.extend_from_slice(&available[..allowed]);
            input.consume(allowed);
            bytes_read = bytes_read.saturating_add(allowed);
            if allowed < take {
                diagnostics.push(format!("input_truncated: max_bytes {max_bytes} reached"));
                return Ok(ParseOutput {
                    events,
                    diagnostics,
                    bytes_read,
                });
            }
            if line.ends_with(b"\n") {
                break;
            }
        }
        if line.is_empty() && ended {
            break;
        }
        line_number += 1;
        if line.len() > DEFAULT_MAX_RECORD_BYTES {
            while !line.ends_with(b"\n") {
                let available = input.fill_buf().map_err(|e| e.to_string())?;
                if available.is_empty() || bytes_read >= max_bytes {
                    break;
                }
                let take = available
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(available.len(), |index| index + 1)
                    .min(max_bytes - bytes_read);
                input.consume(take);
                bytes_read += take;
                if take == 0 {
                    break;
                }
            }
            diagnostics.push(format!(
                "line {line_number}: record_too_large (limit {DEFAULT_MAX_RECORD_BYTES} bytes)"
            ));
            continue;
        }
        if ended && !line.ends_with(b"\n") {
            diagnostics.push(format!(
                "line {line_number}: truncated_record (missing newline at end of input)"
            ));
        }
        match serde_json::from_slice::<Event>(&line) {
            Ok(event) if event.schema_version != SCHEMA_VERSION => diagnostics.push(format!(
                "line {line_number}: unsupported_schema_version {}",
                event.schema_version
            )),
            Ok(event) => {
                if previous_timestamp.is_some_and(|timestamp| event.timestamp_ns < timestamp) {
                    diagnostics.push(format!(
                        "line {line_number}: clock_regression ({} after {})",
                        event.timestamp_ns,
                        previous_timestamp.unwrap_or(0)
                    ));
                }
                previous_timestamp = Some(event.timestamp_ns);
                if events.len() >= max_events {
                    diagnostics.push(format!("event_limit: max_events {max_events} reached"));
                    break;
                }
                events.push(event);
            }
            Err(error) => {
                diagnostics.push(format!("line {line_number}: malformed_record ({error})"));
            }
        }
    }
    Ok(ParseOutput {
        events,
        diagnostics,
        bytes_read,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_valid_rows_and_reports_regression_truncation_and_oversize() {
        let trace = concat!(
            "{\"schema_version\":1,\"timestamp_ns\":5,\"thread_id\":1,\"event\":\"acquire\"}\n",
            "{\"schema_version\":1,\"timestamp_ns\":3,\"thread_id\":1,\"event\":\"release\"}\n",
            "{\"schema_version\":1,\"timestamp_ns\":7,\"thread_id\":1,\"event\":\"runnable\"}"
        );
        let parsed = parse(trace.as_bytes(), 2048, 10).unwrap();
        assert_eq!(parsed.events.len(), 3);
        assert!(parsed
            .diagnostics
            .iter()
            .any(|d| d.contains("clock_regression")));
        assert!(parsed
            .diagnostics
            .iter()
            .any(|d| d.contains("truncated_record")));

        let oversized = format!("{}\n", " ".repeat(DEFAULT_MAX_RECORD_BYTES + 1));
        let parsed = parse(oversized.as_bytes(), oversized.len(), 10).unwrap();
        assert!(parsed.events.is_empty());
        assert!(parsed
            .diagnostics
            .iter()
            .any(|d| d.contains("record_too_large")));
    }

    #[test]
    fn reports_byte_and_event_caps_without_discarding_prior_events() {
        let trace = concat!(
            "{\"schema_version\":1,\"timestamp_ns\":1,\"thread_id\":1,\"event\":\"acquire\"}\n",
            "{\"schema_version\":1,\"timestamp_ns\":2,\"thread_id\":1,\"event\":\"release\"}\n"
        );
        let by_events = parse(trace.as_bytes(), 2048, 1).unwrap();
        assert_eq!(by_events.events.len(), 1);
        assert!(by_events
            .diagnostics
            .iter()
            .any(|d| d.contains("event_limit")));
        let by_bytes = parse(trace.as_bytes(), 20, 10).unwrap();
        assert!(by_bytes
            .diagnostics
            .iter()
            .any(|d| d.contains("input_truncated")));
    }

    #[test]
    fn oversized_line_is_discarded_and_parser_respects_byte_budget() {
        let input = format!("{}\n{{\"schema_version\":1}}\n", "x".repeat(200_000));
        let parsed = parse(input.as_bytes(), 300_000, 10).unwrap();
        assert!(parsed.events.is_empty());
        assert!(parsed
            .diagnostics
            .iter()
            .any(|d| d.contains("record_too_large")));

        let parsed = parse(input.as_bytes(), 100, 10).unwrap();
        assert!(parsed.bytes_read <= 100);
        assert!(parsed
            .diagnostics
            .iter()
            .any(|d| d.contains("input_truncated")));
    }
}
