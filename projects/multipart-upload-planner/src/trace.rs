use crate::UploadPlan;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Events use `{"kind":"uploaded","part":1}`. Repeated initiation and
/// successful upload events are idempotent while the upload is active. Each
/// `retried` event represents a distinct retry request; traces that replay
/// individual events should deduplicate them before reduction. Events after a
/// terminal transition are rejected, except a repeated identical terminal
/// event, which is idempotent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Initiated,
    Uploaded { part: u32 },
    Retried { part: u32 },
    Completed,
    Aborted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceReport {
    pub valid: bool,
    pub diagnostics: Vec<String>,
    pub request_count: u64,
    pub requests: BTreeMap<String, u64>,
    pub transfer_parallelism: u32,
    pub uploaded_parts: Vec<u32>,
    pub retry_attempts: BTreeMap<u32, u32>,
    /// Successfully uploaded bytes still reusable in the active multipart upload.
    pub recoverable_work_bytes: u64,
    /// Bytes that still need transfer; aborted uploads must be restarted in full.
    pub remaining_work_bytes: u64,
    pub completed: bool,
    pub aborted: bool,
    pub idempotent_events: u64,
}

pub fn reduce_trace(plan: UploadPlan, events: Vec<Event>) -> TraceReport {
    let mut diagnostics = Vec::new();
    let expected: BTreeSet<u32> = plan.parts.iter().map(|p| p.number).collect();
    let sizes: BTreeMap<u32, u64> = plan
        .parts
        .iter()
        .map(|p| (p.number, p.size_bytes))
        .collect();
    let mut uploaded = BTreeSet::new();
    let mut retries = BTreeMap::<u32, u32>::new();
    let mut requests = BTreeMap::<String, u64>::new();
    let mut initiated = false;
    let mut completed = false;
    let mut aborted = false;
    let mut idempotent_events = 0;

    for (index, event) in events.into_iter().enumerate() {
        let position = index + 1;
        if completed {
            if event == Event::Completed {
                idempotent_events += 1;
                continue;
            }
            diagnostics.push(format!(
                "event {position}: event follows a terminal transition"
            ));
            continue;
        }
        if aborted {
            if event == Event::Aborted {
                idempotent_events += 1;
                continue;
            }
            diagnostics.push(format!(
                "event {position}: event follows a terminal transition"
            ));
            continue;
        }
        match event {
            Event::Initiated => {
                if initiated {
                    idempotent_events += 1;
                } else {
                    initiated = true;
                    *requests.entry("initiate".into()).or_default() += 1;
                }
            }
            Event::Uploaded { part } => {
                if !initiated {
                    diagnostics.push(format!("event {position}: upload before initiation"));
                    continue;
                }
                if !expected.contains(&part) {
                    diagnostics.push(format!("event {position}: part {part} is out of range"));
                    continue;
                }
                if uploaded.contains(&part) {
                    idempotent_events += 1;
                    continue;
                }
                uploaded.insert(part);
                *requests.entry("upload_part".into()).or_default() += 1;
            }
            Event::Retried { part } => {
                if !initiated {
                    diagnostics.push(format!("event {position}: retry before initiation"));
                    continue;
                }
                if !expected.contains(&part) {
                    diagnostics.push(format!("event {position}: part {part} is out of range"));
                    continue;
                }
                if uploaded.contains(&part) {
                    diagnostics.push(format!(
                        "event {position}: retry after part {part} succeeded"
                    ));
                    continue;
                }
                let attempts = retries.entry(part).or_default();
                *attempts = attempts.saturating_add(1);
                *requests.entry("retry_part".into()).or_default() += 1;
            }
            Event::Completed => {
                if !initiated {
                    diagnostics.push(format!("event {position}: completion before initiation"));
                    continue;
                }
                if uploaded != expected {
                    let missing: Vec<_> = expected.difference(&uploaded).copied().collect();
                    diagnostics.push(format!(
                        "event {position}: completion missing parts {missing:?}"
                    ));
                    continue;
                }
                completed = true;
                *requests.entry("complete".into()).or_default() += 1;
            }
            Event::Aborted => {
                if !initiated {
                    diagnostics.push(format!("event {position}: abort before initiation"));
                    continue;
                }
                aborted = true;
                *requests.entry("abort".into()).or_default() += 1;
            }
        }
    }
    let uploaded_bytes = uploaded.iter().fold(0_u64, |total, part| {
        total.saturating_add(sizes.get(part).copied().unwrap_or_default())
    });
    let recoverable_work_bytes = if initiated && !completed && !aborted {
        uploaded_bytes
    } else {
        0
    };
    let remaining_work_bytes = if completed {
        0
    } else if aborted {
        plan.object_size_bytes
    } else {
        plan.object_size_bytes.saturating_sub(uploaded_bytes)
    };
    let request_count = requests.values().sum();
    TraceReport {
        valid: diagnostics.is_empty(),
        diagnostics,
        request_count,
        requests,
        // A sequential event trace does not encode overlapping intervals; the
        // plan's configured transfer width is the maximum admissible width.
        transfer_parallelism: u32::try_from(plan.concurrency.min(plan.parts.len()))
            .unwrap_or(u32::MAX),
        uploaded_parts: uploaded.into_iter().collect(),
        retry_attempts: retries,
        recoverable_work_bytes,
        remaining_work_bytes,
        completed,
        aborted,
        idempotent_events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Part;

    fn plan() -> UploadPlan {
        UploadPlan {
            object_size_bytes: 12,
            part_size_bytes: 6,
            concurrency: 2,
            parts: vec![
                Part {
                    number: 1,
                    offset_bytes: 0,
                    size_bytes: 6,
                },
                Part {
                    number: 2,
                    offset_bytes: 6,
                    size_bytes: 6,
                },
            ],
            request_count: 3,
            recoverable_work_bytes: 6,
        }
    }

    #[test]
    fn duplicate_upload_is_idempotent_and_success_completes() {
        let report = reduce_trace(
            plan(),
            vec![
                Event::Initiated,
                Event::Uploaded { part: 1 },
                Event::Uploaded { part: 1 },
                Event::Uploaded { part: 2 },
                Event::Completed,
            ],
        );
        assert!(report.valid);
        assert!(report.completed);
        assert_eq!(report.idempotent_events, 1);
        assert_eq!(report.request_count, 4);
        assert_eq!(report.recoverable_work_bytes, 0);
        assert_eq!(report.remaining_work_bytes, 0);
    }

    #[test]
    fn missing_parts_prevent_completion_and_interrupted_trace_reports_work() {
        let report = reduce_trace(
            plan(),
            vec![
                Event::Initiated,
                Event::Uploaded { part: 1 },
                Event::Retried { part: 2 },
                Event::Completed,
            ],
        );
        assert!(!report.valid);
        assert!(!report.completed);
        assert_eq!(report.recoverable_work_bytes, 6);
        assert_eq!(report.remaining_work_bytes, 6);
        assert_eq!(report.retry_attempts.get(&2), Some(&1));
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.contains("missing parts")));
    }

    #[test]
    fn repeated_retries_count_attempts_and_post_terminal_events_are_invalid() {
        let report = reduce_trace(
            plan(),
            vec![
                Event::Initiated,
                Event::Retried { part: 2 },
                Event::Retried { part: 2 },
                Event::Uploaded { part: 1 },
                Event::Uploaded { part: 2 },
                Event::Completed,
                Event::Uploaded { part: 1 },
            ],
        );

        assert!(!report.valid);
        assert_eq!(report.retry_attempts.get(&2), Some(&2));
        assert_eq!(report.requests.get("retry_part"), Some(&2));
        assert_eq!(report.transfer_parallelism, 2);
        assert!(report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.contains("terminal transition")));
    }

    #[test]
    fn abort_discards_reusable_parts_but_duplicate_abort_is_idempotent() {
        let report = reduce_trace(
            plan(),
            vec![
                Event::Initiated,
                Event::Uploaded { part: 1 },
                Event::Aborted,
                Event::Aborted,
            ],
        );

        assert!(report.valid);
        assert!(report.aborted);
        assert_eq!(report.idempotent_events, 1);
        assert_eq!(report.recoverable_work_bytes, 0);
        assert_eq!(report.remaining_work_bytes, 12);
    }
}
