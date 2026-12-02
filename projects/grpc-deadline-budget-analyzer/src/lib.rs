use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_MAX_EVENTS: usize = 100_000;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Start {
        call_id: String,
        #[serde(default)]
        parent_id: Option<String>,
        ts_ns: u64,
        deadline_ns: Option<u64>,
    },
    Attempt {
        call_id: String,
        attempt: u32,
        ts_ns: u64,
    },
    Complete {
        call_id: String,
        ts_ns: u64,
    },
    Deadline {
        call_id: String,
        deadline_ns: u64,
        ts_ns: u64,
    },
}

impl Event {
    fn ts(&self) -> u64 {
        match self {
            Self::Start { ts_ns, .. }
            | Self::Attempt { ts_ns, .. }
            | Self::Complete { ts_ns, .. }
            | Self::Deadline { ts_ns, .. } => *ts_ns,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub call_id: String,
    pub message: String,
    pub evidence_path: Vec<String>,
    pub remaining_budget_ns: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub schema_version: u32,
    pub event_count: usize,
    pub call_count: usize,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone)]
struct Call {
    parent: Option<String>,
    start: u64,
    deadline: Option<u64>,
    last_ts: u64,
    completed: bool,
    attempts: BTreeSet<u32>,
    children: BTreeSet<String>,
}

pub fn analyze(events: &[Event], max_events: usize, fanout_limit: usize) -> Summary {
    let mut findings = Vec::new();
    if events.len() > max_events {
        return Summary {
            schema_version: 1,
            event_count: events.len(),
            call_count: 0,
            findings: vec![Finding {
                code: "trace_limit_exceeded".into(),
                call_id: "".into(),
                message: format!(
                    "{} events exceed configured limit {max_events}",
                    events.len()
                ),
                evidence_path: vec![],
                remaining_budget_ns: None,
            }],
        };
    }
    let mut calls: BTreeMap<String, Call> = BTreeMap::new();
    let mut previous_ts = 0;
    for event in events {
        let ts = event.ts();
        if ts < previous_ts {
            findings.push(Finding {
                code: "non_monotonic_time".into(),
                call_id: event_call_id(event).into(),
                message: format!("timestamp {ts} precedes previous timestamp {previous_ts}"),
                evidence_path: vec![event_call_id(event).into()],
                remaining_budget_ns: None,
            });
        }
        previous_ts = ts;
        match event {
            Event::Start {
                call_id,
                parent_id,
                ts_ns,
                deadline_ns,
            } => {
                if calls.contains_key(call_id) {
                    findings.push(impossible(
                        call_id,
                        "call started more than once",
                        path(call_id, &calls),
                    ));
                    continue;
                }
                let parent_deadline = parent_id
                    .as_ref()
                    .and_then(|p| calls.get(p))
                    .and_then(|c| c.deadline);
                if let Some(parent) = parent_id {
                    if !calls.contains_key(parent) {
                        findings.push(impossible(
                            call_id,
                            &format!("unknown parent call {parent}"),
                            vec![parent.clone(), call_id.clone()],
                        ));
                    } else {
                        calls
                            .get_mut(parent)
                            .unwrap()
                            .children
                            .insert(call_id.clone());
                    }
                }
                if parent_deadline.is_some() && *deadline_ns != parent_deadline {
                    findings.push(Finding {
                        code: "unpropagated_deadline".into(),
                        call_id: call_id.clone(),
                        message: format!(
                            "child deadline {:?} differs from parent deadline {:?}",
                            deadline_ns, parent_deadline
                        ),
                        evidence_path: parent_id
                            .iter()
                            .cloned()
                            .chain(std::iter::once(call_id.clone()))
                            .collect(),
                        remaining_budget_ns: parent_deadline.map(|d| d.saturating_sub(*ts_ns)),
                    });
                }
                calls.insert(
                    call_id.clone(),
                    Call {
                        parent: parent_id.clone(),
                        start: *ts_ns,
                        deadline: *deadline_ns,
                        last_ts: *ts_ns,
                        completed: false,
                        attempts: BTreeSet::new(),
                        children: BTreeSet::new(),
                    },
                );
            }
            Event::Attempt {
                call_id,
                attempt,
                ts_ns,
            } => {
                if let Some(c) = calls.get_mut(call_id) {
                    if c.completed || *ts_ns < c.last_ts || !c.attempts.insert(*attempt) {
                        findings.push(impossible(
                            call_id,
                            "duplicate, out-of-order, or post-completion attempt",
                            path(call_id, &calls),
                        ));
                    } else {
                        c.last_ts = *ts_ns;
                        if let Some(deadline) = c.deadline {
                            if *ts_ns > deadline {
                                findings.push(Finding {
                                    code: "over_budget_retry".into(),
                                    call_id: call_id.clone(),
                                    message: format!("attempt {attempt} starts after deadline"),
                                    evidence_path: path(call_id, &calls),
                                    remaining_budget_ns: Some(deadline.saturating_sub(*ts_ns)),
                                });
                            }
                        }
                    }
                } else {
                    findings.push(impossible(
                        call_id,
                        "attempt without start",
                        vec![call_id.clone()],
                    ));
                }
            }
            Event::Deadline {
                call_id,
                deadline_ns,
                ts_ns,
            } => {
                if let Some(c) = calls.get_mut(call_id) {
                    if *ts_ns < c.last_ts || c.completed || *deadline_ns < *ts_ns {
                        findings.push(impossible(
                            call_id,
                            "invalid deadline event sequence",
                            path(call_id, &calls),
                        ));
                    } else {
                        c.deadline = Some(*deadline_ns);
                        c.last_ts = *ts_ns;
                    }
                } else {
                    findings.push(impossible(
                        call_id,
                        "deadline without start",
                        vec![call_id.clone()],
                    ));
                }
            }
            Event::Complete { call_id, ts_ns } => {
                if let Some(c) = calls.get_mut(call_id) {
                    if c.completed || *ts_ns < c.last_ts {
                        findings.push(impossible(
                            call_id,
                            "duplicate or out-of-order completion",
                            path(call_id, &calls),
                        ));
                    } else {
                        c.completed = true;
                        c.last_ts = *ts_ns;
                        if let Some(deadline) = c.deadline {
                            if *ts_ns > deadline {
                                findings.push(Finding {
                                    code: "completion_after_deadline".into(),
                                    call_id: call_id.clone(),
                                    message: "call completed after its deadline".into(),
                                    evidence_path: path(call_id, &calls),
                                    remaining_budget_ns: Some(deadline.saturating_sub(*ts_ns)),
                                });
                            }
                        }
                    }
                } else {
                    findings.push(impossible(
                        call_id,
                        "completion without start",
                        vec![call_id.clone()],
                    ));
                }
            }
        }
    }
    for (id, call) in &calls {
        if call.children.len() > fanout_limit {
            findings.push(Finding {
                code: "excessive_fanout".into(),
                call_id: id.clone(),
                message: format!(
                    "{} children exceed limit {fanout_limit}",
                    call.children.len()
                ),
                evidence_path: std::iter::once(id.clone())
                    .chain(call.children.iter().cloned())
                    .collect(),
                remaining_budget_ns: call.deadline.map(|d| d.saturating_sub(call.start)),
            });
        }
    }
    findings
        .sort_by(|a, b| (&a.call_id, &a.code, &a.message).cmp(&(&b.call_id, &b.code, &b.message)));
    Summary {
        schema_version: 1,
        event_count: events.len(),
        call_count: calls.len(),
        findings,
    }
}

fn event_call_id(e: &Event) -> &str {
    match e {
        Event::Start { call_id, .. }
        | Event::Attempt { call_id, .. }
        | Event::Complete { call_id, .. }
        | Event::Deadline { call_id, .. } => call_id,
    }
}
fn path(id: &str, calls: &BTreeMap<String, Call>) -> Vec<String> {
    let mut p = vec![id.to_owned()];
    let mut parent = calls.get(id).and_then(|c| c.parent.as_deref());
    while let Some(id) = parent {
        p.push(id.to_owned());
        parent = calls.get(id).and_then(|c| c.parent.as_deref());
    }
    p.reverse();
    p
}
fn impossible(id: &str, message: &str, evidence_path: Vec<String>) -> Finding {
    Finding {
        code: "impossible_sequence".into(),
        call_id: id.into(),
        message: message.into(),
        evidence_path,
        remaining_budget_ns: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_budget_retry_and_propagation_are_exact_and_deterministic() {
        let events = vec![
            Event::Start {
                call_id: "root".into(),
                parent_id: None,
                ts_ns: 0,
                deadline_ns: Some(100),
            },
            Event::Start {
                call_id: "child".into(),
                parent_id: Some("root".into()),
                ts_ns: 20,
                deadline_ns: Some(80),
            },
            Event::Attempt {
                call_id: "child".into(),
                attempt: 2,
                ts_ns: 90,
            },
        ];
        let a = analyze(&events, 100, 8);
        let b = analyze(&events, 100, 8);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(
            a.findings
                .iter()
                .map(|f| (f.code.as_str(), f.remaining_budget_ns))
                .collect::<Vec<_>>(),
            vec![
                ("over_budget_retry", Some(0)),
                ("unpropagated_deadline", Some(80))
            ]
        );
    }
    #[test]
    fn malformed_trace_is_reported_and_fanout_is_bounded() {
        let events = vec![
            Event::Complete {
                call_id: "missing".into(),
                ts_ns: 1,
            },
            Event::Start {
                call_id: "p".into(),
                parent_id: None,
                ts_ns: 2,
                deadline_ns: None,
            },
            Event::Start {
                call_id: "a".into(),
                parent_id: Some("p".into()),
                ts_ns: 3,
                deadline_ns: None,
            },
            Event::Start {
                call_id: "b".into(),
                parent_id: Some("p".into()),
                ts_ns: 4,
                deadline_ns: None,
            },
        ];
        let report = analyze(&events, 10, 1);
        assert!(report
            .findings
            .iter()
            .any(|f| f.code == "impossible_sequence"));
        assert!(report.findings.iter().any(|f| f.code == "excessive_fanout"));
    }
}
