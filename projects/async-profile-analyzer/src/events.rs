//! Event schema and validated JSONL ingestion.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, Lines};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventKind {
    Spawn { parent: Option<String> },
    Start,
    Finish,
    AwaitStart { target: String },
    AwaitEnd { target: String },
    ResourceWait { resource: String },
    ResourceAcquire { resource: String },
    ResourceRelease { resource: String },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Event {
    pub timestamp: u64,
    pub task: String,
    #[serde(flatten)]
    pub kind: EventKind,
}

impl Event {
    pub fn validate(&self) -> Result<(), String> {
        if self.task.trim().is_empty() {
            return Err("task must not be empty".into());
        }
        let nonempty = match &self.kind {
            EventKind::Spawn { parent } => parent.as_deref(),
            EventKind::AwaitStart { target } | EventKind::AwaitEnd { target } => {
                Some(target.as_str())
            }
            EventKind::ResourceWait { resource }
            | EventKind::ResourceAcquire { resource }
            | EventKind::ResourceRelease { resource } => Some(resource.as_str()),
            EventKind::Start | EventKind::Finish => None,
        };
        if nonempty.is_some_and(|value| value.trim().is_empty()) {
            return Err("relationship and resource identifiers must not be empty".into());
        }
        if let EventKind::Spawn {
            parent: Some(parent),
        } = &self.kind
        {
            if parent == &self.task {
                return Err("a task cannot be its own parent".into());
            }
        }
        if let EventKind::AwaitStart { target } | EventKind::AwaitEnd { target } = &self.kind {
            if target == &self.task {
                return Err("a task cannot await itself".into());
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct IngestError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for IngestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for IngestError {}

pub struct EventReader<R: BufRead> {
    lines: Lines<R>,
    line: usize,
    previous_timestamp: Option<u64>,
    max_line_bytes: usize,
}

impl<R: BufRead> EventReader<R> {
    pub fn new(reader: R, max_line_bytes: usize) -> Self {
        Self {
            lines: reader.lines(),
            line: 0,
            previous_timestamp: None,
            max_line_bytes,
        }
    }
}

impl<R: BufRead> Iterator for EventReader<R> {
    type Item = Result<Event, IngestError>;

    fn next(&mut self) -> Option<Self::Item> {
        let line = self.lines.next()?;
        self.line += 1;
        let text = match line {
            Ok(text) => text,
            Err(error) => {
                return Some(Err(IngestError {
                    line: self.line,
                    message: error.to_string(),
                }))
            }
        };
        if text.len() > self.max_line_bytes {
            return Some(Err(IngestError {
                line: self.line,
                message: format!("line exceeds {} byte limit", self.max_line_bytes),
            }));
        }
        if text.trim().is_empty() {
            return Some(Err(IngestError {
                line: self.line,
                message: "blank lines are not valid JSONL events".into(),
            }));
        }
        let event: Event = match serde_json::from_str(&text) {
            Ok(event) => event,
            Err(error) => {
                return Some(Err(IngestError {
                    line: self.line,
                    message: error.to_string(),
                }))
            }
        };
        if let Err(message) = event.validate() {
            return Some(Err(IngestError {
                line: self.line,
                message,
            }));
        }
        if let Some(previous) = self.previous_timestamp {
            if event.timestamp < previous {
                return Some(Err(IngestError {
                    line: self.line,
                    message: format!(
                        "timestamp {} precedes previous timestamp {previous}",
                        event.timestamp
                    ),
                }));
            }
        }
        self.previous_timestamp = Some(event.timestamp);
        Some(Ok(event))
    }
}

pub fn read_events<R: BufRead>(reader: R) -> Result<Vec<Event>, IngestError> {
    EventReader::new(reader, 1024 * 1024).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn validates_flat_jsonl_and_timestamp_order() {
        let text = concat!(
            "{\"timestamp\":1,\"task\":\"a\",\"kind\":\"start\"}\n",
            "{\"timestamp\":2,\"task\":\"a\",\"kind\":\"await_start\",\"target\":\"b\"}\n"
        );
        let events = read_events(Cursor::new(text)).unwrap();
        assert_eq!(events.len(), 2);
        let invalid = "{\"timestamp\":2,\"task\":\"a\",\"kind\":\"start\"}\n{\"timestamp\":1,\"task\":\"a\",\"kind\":\"finish\"}\n";
        assert!(read_events(Cursor::new(invalid))
            .unwrap_err()
            .message
            .contains("precedes"));
    }

    #[test]
    fn rejects_missing_await_target() {
        let input = "{\"timestamp\":1,\"task\":\"a\",\"kind\":\"await_start\"}\n";
        assert!(read_events(Cursor::new(input)).is_err());
    }
}
