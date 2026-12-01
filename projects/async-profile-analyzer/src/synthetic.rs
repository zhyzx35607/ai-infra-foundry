//! Small deterministic traces for exercising wait attribution and graph diagnostics.
use crate::events::{Event, EventKind};

/// Built-in workloads cover a resource bottleneck, a long resource wait, and an await cycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scenario {
    Contention,
    Starvation,
    AwaitCycle,
}

/// Produce a stable, timestamp-ordered trace. Timestamps are integer nanoseconds.
pub fn generate(scenario: Scenario) -> Vec<Event> {
    let mut events = match scenario {
        Scenario::Contention => vec![
            event(0, "root", EventKind::Spawn { parent: None }),
            event(
                0,
                "holder",
                EventKind::Spawn {
                    parent: Some("root".into()),
                },
            ),
            event(
                0,
                "worker",
                EventKind::Spawn {
                    parent: Some("root".into()),
                },
            ),
            event(0, "root", EventKind::Start),
            event(0, "holder", EventKind::Start),
            event(1, "worker", EventKind::Start),
            event(
                2,
                "holder",
                EventKind::ResourceAcquire {
                    resource: "db".into(),
                },
            ),
            event(
                2,
                "root",
                EventKind::AwaitStart {
                    target: "worker".into(),
                },
            ),
            event(
                3,
                "worker",
                EventKind::ResourceWait {
                    resource: "db".into(),
                },
            ),
            event(
                8,
                "holder",
                EventKind::ResourceRelease {
                    resource: "db".into(),
                },
            ),
            event(
                8,
                "worker",
                EventKind::ResourceAcquire {
                    resource: "db".into(),
                },
            ),
            event(
                12,
                "worker",
                EventKind::ResourceRelease {
                    resource: "db".into(),
                },
            ),
            event(13, "worker", EventKind::Finish),
            event(
                13,
                "root",
                EventKind::AwaitEnd {
                    target: "worker".into(),
                },
            ),
            event(14, "root", EventKind::Finish),
            event(15, "holder", EventKind::Finish),
        ],
        Scenario::Starvation => vec![
            event(0, "service", EventKind::Spawn { parent: None }),
            event(
                0,
                "lock_owner",
                EventKind::Spawn {
                    parent: Some("service".into()),
                },
            ),
            event(
                0,
                "request",
                EventKind::Spawn {
                    parent: Some("service".into()),
                },
            ),
            event(0, "service", EventKind::Start),
            event(0, "lock_owner", EventKind::Start),
            event(1, "request", EventKind::Start),
            event(
                1,
                "lock_owner",
                EventKind::ResourceAcquire {
                    resource: "queue".into(),
                },
            ),
            event(
                2,
                "request",
                EventKind::ResourceWait {
                    resource: "queue".into(),
                },
            ),
            event(
                20,
                "lock_owner",
                EventKind::ResourceRelease {
                    resource: "queue".into(),
                },
            ),
            event(
                20,
                "request",
                EventKind::ResourceAcquire {
                    resource: "queue".into(),
                },
            ),
            event(
                21,
                "request",
                EventKind::ResourceRelease {
                    resource: "queue".into(),
                },
            ),
            event(22, "request", EventKind::Finish),
            event(23, "lock_owner", EventKind::Finish),
            event(24, "service", EventKind::Finish),
        ],
        Scenario::AwaitCycle => vec![
            event(0, "a", EventKind::Spawn { parent: None }),
            event(
                0,
                "b",
                EventKind::Spawn {
                    parent: Some("a".into()),
                },
            ),
            event(0, "a", EventKind::Start),
            event(0, "b", EventKind::Start),
            event(1, "a", EventKind::AwaitStart { target: "b".into() }),
            event(2, "b", EventKind::AwaitStart { target: "a".into() }),
        ],
    };
    // Explicit stable ordering makes equal-timestamp serialization reproducible.
    events.sort_by(|left, right| {
        left.timestamp
            .cmp(&right.timestamp)
            .then_with(|| left.task.cmp(&right.task))
    });
    events
}

/// Serialize a generated trace as newline-delimited JSON, with a final newline.
pub fn to_jsonl(events: &[Event]) -> Result<String, serde_json::Error> {
    let mut output = String::new();
    for event in events {
        output.push_str(&serde_json::to_string(event)?);
        output.push('\n');
    }
    Ok(output)
}

fn event(timestamp: u64, task: &str, kind: EventKind) -> Event {
    Event {
        timestamp,
        task: task.into(),
        kind,
    }
}
