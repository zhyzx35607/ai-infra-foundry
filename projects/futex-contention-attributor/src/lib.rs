use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::BufRead;

pub const TRACE_VERSION: u32 = 1;
pub const MAX_LINE_BYTES: usize = 64 * 1024;
pub const MAX_EVENTS: usize = 100_000;
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_STACK_FRAMES: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Wait,
    Wake,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Event {
    pub version: u32,
    pub timestamp_ns: u64,
    pub thread: String,
    pub futex: String,
    pub operation: Operation,
    #[serde(default)]
    pub stack: Vec<String>,
}

impl Event {
    fn validate(&self) -> Result<(), String> {
        if self.version != TRACE_VERSION {
            return Err(format!(
                "unsupported trace version {}; expected {TRACE_VERSION}",
                self.version
            ));
        }
        if self.thread.is_empty() || self.thread.len() > MAX_ID_BYTES {
            return Err(format!("thread must contain 1..={MAX_ID_BYTES} bytes"));
        }
        if self.futex.is_empty() || self.futex.len() > MAX_ID_BYTES {
            return Err(format!("futex must contain 1..={MAX_ID_BYTES} bytes"));
        }
        if self.stack.len() > MAX_STACK_FRAMES {
            return Err(format!("stack exceeds {MAX_STACK_FRAMES} frames"));
        }
        if self
            .stack
            .iter()
            .any(|frame| frame.is_empty() || frame.len() > MAX_ID_BYTES)
        {
            return Err(format!(
                "each stack frame must contain 1..={MAX_ID_BYTES} bytes"
            ));
        }
        Ok(())
    }
}

pub fn parse_jsonl<R: BufRead>(reader: R) -> Result<Vec<Event>, String> {
    let mut events = Vec::new();
    for (idx, line) in reader.lines().enumerate() {
        let line_no = idx + 1;
        let line = line.map_err(|e| format!("line {line_no}: {e}"))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(format!("line {line_no} exceeds {MAX_LINE_BYTES} bytes"));
        }
        if line.trim().is_empty() {
            continue;
        }
        if events.len() == MAX_EVENTS {
            return Err(format!("event count exceeds {MAX_EVENTS}"));
        }
        let event: Event =
            serde_json::from_str(&line).map_err(|e| format!("line {line_no}: {e}"))?;
        event
            .validate()
            .map_err(|e| format!("line {line_no}: {e}"))?;
        events.push(event);
    }
    Ok(events)
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Diagnostic {
    UnmatchedWake {
        futex: String,
        timestamp_ns: u64,
        thread: String,
    },
    IncompleteWait {
        futex: String,
        start_ns: u64,
        thread: String,
    },
    AmbiguousWake {
        futex: String,
        timestamp_ns: u64,
        candidates: Vec<String>,
    },
    NonMonotonicTimestamp {
        previous_ns: u64,
        timestamp_ns: u64,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Interval {
    pub futex: String,
    pub thread: String,
    pub start_ns: u64,
    pub end_ns: u64,
    pub duration_ns: u64,
    pub wait_stack: Vec<String>,
    pub wake_thread: String,
    pub wake_stack: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct MetricSummary {
    pub waits: usize,
    pub total_wait_ns: u64,
    pub mean_wait_ns: f64,
    pub p50_wait_ns: u64,
    pub p95_wait_ns: u64,
    pub p99_wait_ns: u64,
    pub wakes: usize,
    pub matched_wakes: usize,
    pub wake_efficiency: f64,
    pub convoy_count: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub trace_version: u32,
    pub events: usize,
    pub intervals: Vec<Interval>,
    pub diagnostics: Vec<Diagnostic>,
    pub by_lock: BTreeMap<String, MetricSummary>,
    pub by_thread: BTreeMap<String, MetricSummary>,
}

#[derive(Clone)]
struct Pending {
    timestamp_ns: u64,
    thread: String,
    stack: Vec<String>,
}

pub fn analyze(events: &[Event]) -> Report {
    let mut pending: BTreeMap<String, VecDeque<Pending>> = BTreeMap::new();
    let mut intervals = Vec::new();
    let mut diagnostics = Vec::new();
    let mut wakes: BTreeMap<String, usize> = BTreeMap::new();
    let mut previous = None;
    for event in events {
        if let Some(last) = previous {
            if event.timestamp_ns < last {
                diagnostics.push(Diagnostic::NonMonotonicTimestamp {
                    previous_ns: last,
                    timestamp_ns: event.timestamp_ns,
                });
            }
        }
        previous = Some(event.timestamp_ns);
        match event.operation {
            Operation::Wait => pending
                .entry(event.futex.clone())
                .or_default()
                .push_back(Pending {
                    timestamp_ns: event.timestamp_ns,
                    thread: event.thread.clone(),
                    stack: event.stack.clone(),
                }),
            Operation::Wake => {
                *wakes.entry(event.futex.clone()).or_default() += 1;
                let queue = pending.entry(event.futex.clone()).or_default();
                if queue.is_empty() {
                    diagnostics.push(Diagnostic::UnmatchedWake {
                        futex: event.futex.clone(),
                        timestamp_ns: event.timestamp_ns,
                        thread: event.thread.clone(),
                    });
                } else {
                    if queue.len() > 1 {
                        diagnostics.push(Diagnostic::AmbiguousWake {
                            futex: event.futex.clone(),
                            timestamp_ns: event.timestamp_ns,
                            candidates: queue
                                .iter()
                                .map(|p| p.thread.clone())
                                .collect::<BTreeSet<_>>()
                                .into_iter()
                                .collect(),
                        });
                    }
                    let waiter = queue.pop_front().expect("nonempty queue");
                    intervals.push(Interval {
                        futex: event.futex.clone(),
                        thread: waiter.thread,
                        start_ns: waiter.timestamp_ns,
                        end_ns: event.timestamp_ns,
                        duration_ns: event.timestamp_ns.saturating_sub(waiter.timestamp_ns),
                        wait_stack: waiter.stack,
                        wake_thread: event.thread.clone(),
                        wake_stack: event.stack.clone(),
                    });
                }
            }
        }
    }
    for (futex, queue) in pending {
        for p in queue {
            diagnostics.push(Diagnostic::IncompleteWait {
                futex: futex.clone(),
                start_ns: p.timestamp_ns,
                thread: p.thread,
            });
        }
    }
    intervals.sort_by(|a, b| {
        (&a.futex, a.start_ns, &a.thread, a.end_ns)
            .cmp(&(&b.futex, b.start_ns, &b.thread, b.end_ns))
    });
    let mut lock_values: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut thread_values: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut matched: BTreeMap<String, usize> = BTreeMap::new();
    for i in &intervals {
        lock_values
            .entry(i.futex.clone())
            .or_default()
            .push(i.duration_ns);
        thread_values
            .entry(i.thread.clone())
            .or_default()
            .push(i.duration_ns);
        *matched.entry(i.futex.clone()).or_default() += 1;
    }
    let by_lock = lock_values
        .into_iter()
        .map(|(key, values)| {
            let summary = summarize(
                values,
                *wakes.get(&key).unwrap_or(&0),
                *matched.get(&key).unwrap_or(&0),
            );
            (key, summary)
        })
        .collect();
    let by_thread = thread_values
        .into_iter()
        .map(|(key, values)| {
            let summary = summarize(values, 0, 0);
            (key, summary)
        })
        .collect();
    diagnostics.sort_by_key(|d| serde_json::to_string(d).unwrap_or_default());
    Report {
        trace_version: TRACE_VERSION,
        events: events.len(),
        intervals,
        diagnostics,
        by_lock,
        by_thread,
    }
}

fn summarize(mut waits: Vec<u64>, wakes: usize, matched: usize) -> MetricSummary {
    waits.sort_unstable();
    let total_wait_ns = waits.iter().copied().sum();
    let percentile = |p: usize| -> u64 {
        if waits.is_empty() {
            0
        } else {
            waits[((waits.len() - 1) * p).div_ceil(100)]
        }
    };
    let convoy_count = waits
        .windows(2)
        .filter(|pair| pair[0] >= 1_000_000 && pair[1] >= 1_000_000)
        .count();
    MetricSummary {
        waits: waits.len(),
        total_wait_ns,
        mean_wait_ns: if waits.is_empty() {
            0.0
        } else {
            total_wait_ns as f64 / waits.len() as f64
        },
        p50_wait_ns: percentile(50),
        p95_wait_ns: percentile(95),
        p99_wait_ns: percentile(99),
        wakes,
        matched_wakes: matched,
        wake_efficiency: if wakes == 0 {
            0.0
        } else {
            matched as f64 / wakes as f64
        },
        convoy_count,
    }
}

pub fn generate(pattern: &str) -> Result<Vec<Event>, String> {
    let rows: Vec<(u64, &str, &str, Operation)> = match pattern {
        "simple" => vec![
            (1, "t1", "0x100", Operation::Wait),
            (11, "t2", "0x100", Operation::Wake),
        ],
        "convoy" => vec![
            (1, "t1", "0x100", Operation::Wait),
            (2, "t2", "0x100", Operation::Wait),
            (3, "t3", "0x100", Operation::Wait),
            (2_000_001, "w", "0x100", Operation::Wake),
            (3_000_001, "w", "0x100", Operation::Wake),
            (4_000_001, "w", "0x100", Operation::Wake),
        ],
        "wake-without-progress" => vec![
            (1, "t1", "0x100", Operation::Wait),
            (2, "w", "0x100", Operation::Wake),
            (3, "t1", "0x100", Operation::Wait),
        ],
        "incomplete" => vec![
            (1, "t1", "0x100", Operation::Wait),
            (2, "t2", "0x200", Operation::Wake),
        ],
        _ => {
            return Err(
                "pattern must be simple, convoy, wake-without-progress, or incomplete".into(),
            )
        }
    };
    Ok(rows
        .into_iter()
        .map(|(timestamp_ns, thread, futex, operation)| Event {
            version: TRACE_VERSION,
            timestamp_ns,
            thread: thread.into(),
            futex: futex.into(),
            operation,
            stack: Vec::new(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interval_reconstruction_and_incomplete_diagnostics() {
        let events = generate("incomplete").unwrap();
        let report = analyze(&events);
        assert_eq!(report.intervals.len(), 0);
        assert!(report
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::UnmatchedWake { .. })));
        assert!(report
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::IncompleteWait { .. })));
    }
    #[test]
    fn ambiguous_wake_is_reported_and_fifo_interval_is_counted() {
        let report = analyze(&generate("convoy").unwrap());
        assert_eq!(report.intervals.len(), 3);
        assert!(report
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::AmbiguousWake { .. })));
        assert_eq!(report.by_lock["0x100"].matched_wakes, 3);
        assert_eq!(report.by_lock["0x100"].convoy_count, 2);
    }
    #[test]
    fn parser_enforces_version_and_bounds() {
        assert!(parse_jsonl(
            br#"{"version":2,"timestamp_ns":1,"thread":"t","futex":"0x1","operation":"wait"}"#
                .as_slice()
        )
        .is_err());
    }
}
