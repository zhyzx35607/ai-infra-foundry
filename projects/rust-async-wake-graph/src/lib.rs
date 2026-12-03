use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub schema_version: u32,
    pub timestamp_ns: u64,
    pub task_id: String,
    #[serde(default)]
    pub resource_id: Option<String>,
    #[serde(rename = "event")]
    pub kind: EventKind,
    #[serde(default)]
    pub source_task_id: Option<String>,
    #[serde(default)]
    pub made_progress: Option<bool>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Spawn,
    Wake,
    PollStart,
    Yield,
    Complete,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub offset: u64,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Evidence {
    pub wake_offset: u64,
    pub poll_offset: u64,
    pub delay_ns: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TaskReport {
    pub task_id: String,
    pub polls: u64,
    pub wakes: u64,
    pub redundant_wakes: u64,
    pub self_wakes: u64,
    pub no_progress_yields: u64,
    pub completed: bool,
    pub wake_to_poll: Vec<Evidence>,
    pub event_offsets: Vec<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct WakeEdge {
    pub source_task_id: Option<String>,
    pub target_task_id: String,
    pub wake_offset: u64,
    pub poll_offset: Option<u64>,
    pub delay_ns: Option<u64>,
    pub resource_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Ranking {
    pub id: String,
    pub churn: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub schema_version: u32,
    pub events_read: u64,
    pub tasks: Vec<TaskReport>,
    pub wake_graph: Vec<WakeEdge>,
    pub task_churn_ranking: Vec<Ranking>,
    pub resource_churn_ranking: Vec<Ranking>,
    pub critical_chain: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_events: usize,
    pub max_line_bytes: usize,
    pub max_identifier_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_events: 1_000_000,
            max_line_bytes: 64 * 1024,
            max_identifier_bytes: 256,
        }
    }
}

pub fn analyze<R: Read>(reader: R, limits: Limits) -> std::io::Result<Report> {
    let mut reader = std::io::BufReader::new(reader);
    let mut events: Vec<(Event, u64)> = Vec::new();
    let mut diagnostics = Vec::new();
    let mut offset = 0u64;
    let mut line_no = 0usize;
    let mut last_ts = None;
    loop {
        let mut line = Vec::new();
        let remaining = limits.max_bytes.saturating_sub(offset);
        let cap = limits
            .max_line_bytes
            .saturating_add(1)
            .min(remaining.saturating_add(1).min(usize::MAX as u64) as usize);
        if cap == 0 {
            diagnostics.push(Diagnostic {
                line: line_no + 1,
                offset,
                message: "input byte or line limit exceeded".into(),
            });
            break;
        }
        let n = reader
            .by_ref()
            .take(cap as u64)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        line_no += 1;
        if n as u64 > remaining || line.len() > limits.max_line_bytes {
            diagnostics.push(Diagnostic {
                line: line_no,
                offset,
                message: "input byte or line limit exceeded".into(),
            });
            break;
        }
        let event_offset = offset;
        offset += n as u64;
        let data = line.strip_suffix(b"\n").unwrap_or(&line);
        if data.is_empty() {
            diagnostics.push(Diagnostic {
                line: line_no,
                offset: event_offset,
                message: "empty JSONL line".into(),
            });
            continue;
        }
        if events.len() >= limits.max_events {
            diagnostics.push(Diagnostic {
                line: line_no,
                offset: event_offset,
                message: "event limit exceeded".into(),
            });
            break;
        }
        let event: Event = match serde_json::from_slice(data) {
            Ok(e) => e,
            Err(e) => {
                diagnostics.push(Diagnostic {
                    line: line_no,
                    offset: event_offset,
                    message: format!("invalid event: {e}"),
                });
                continue;
            }
        };
        if event.schema_version != SCHEMA_VERSION {
            diagnostics.push(Diagnostic {
                line: line_no,
                offset: event_offset,
                message: format!("unsupported schema_version {}", event.schema_version),
            });
            continue;
        }
        let identifiers = std::iter::once(&event.task_id).chain(event.resource_id.iter());
        if event.task_id.is_empty()
            || identifiers
                .into_iter()
                .any(|s| s.len() > limits.max_identifier_bytes || s.is_empty())
        {
            diagnostics.push(Diagnostic {
                line: line_no,
                offset: event_offset,
                message: "identifier is empty or exceeds limit".into(),
            });
            continue;
        }
        if last_ts.is_some_and(|last| event.timestamp_ns < last) {
            diagnostics.push(Diagnostic {
                line: line_no,
                offset: event_offset,
                message: "out-of-order timestamp".into(),
            });
            continue;
        }
        last_ts = Some(event.timestamp_ns);
        events.push((event, event_offset));
    }
    Ok(reconstruct(events, diagnostics))
}

fn reconstruct(events: Vec<(Event, u64)>, diagnostics: Vec<Diagnostic>) -> Report {
    type PendingWake = (u64, u64, Option<String>, Option<String>);
    #[derive(Default)]
    struct State {
        polls: u64,
        wakes: u64,
        redundant: u64,
        self_wakes: u64,
        no_progress: u64,
        completed: bool,
        offsets: Vec<u64>,
        evidence: Vec<Evidence>,
    }
    let mut states: BTreeMap<String, State> = BTreeMap::new();
    let mut edges = Vec::new();
    let mut resources: BTreeMap<String, u64> = BTreeMap::new();
    let mut pending_global: BTreeMap<String, Vec<PendingWake>> = BTreeMap::new();
    for (e, off) in &events {
        let s = states.entry(e.task_id.clone()).or_default();
        s.offsets.push(*off);
        match &e.kind {
            EventKind::Wake => {
                s.wakes += 1;
                if e.source_task_id.as_deref() == Some(&e.task_id) {
                    s.self_wakes += 1;
                }
                let queue = pending_global.entry(e.task_id.clone()).or_default();
                if !queue.is_empty() {
                    s.redundant += 1;
                }
                queue.push((
                    e.timestamp_ns,
                    *off,
                    e.source_task_id.clone(),
                    e.resource_id.clone(),
                ));
                if let Some(r) = &e.resource_id {
                    *resources.entry(r.clone()).or_default() += 1;
                }
            }
            EventKind::PollStart => {
                s.polls += 1;
                if let Some(queue) = pending_global.get_mut(&e.task_id) {
                    for (ts, wake_off, src, resource) in queue.iter().cloned() {
                        let delay = e.timestamp_ns.saturating_sub(ts);
                        s.evidence.push(Evidence {
                            wake_offset: wake_off,
                            poll_offset: *off,
                            delay_ns: delay,
                        });
                        edges.push(WakeEdge {
                            source_task_id: src,
                            target_task_id: e.task_id.clone(),
                            wake_offset: wake_off,
                            poll_offset: Some(*off),
                            delay_ns: Some(delay),
                            resource_id: resource,
                        });
                    }
                    queue.clear();
                }
            }
            EventKind::Yield => {
                if e.made_progress == Some(false) {
                    s.no_progress += 1;
                }
            }
            EventKind::Complete => {
                s.completed = true;
                pending_global.remove(&e.task_id);
            }
            EventKind::Spawn => {}
        }
    }
    for (task, queue) in pending_global {
        for (_, off, src, resource) in queue {
            edges.push(WakeEdge {
                source_task_id: src,
                target_task_id: task.clone(),
                wake_offset: off,
                poll_offset: None,
                delay_ns: None,
                resource_id: resource,
            });
        }
    }
    edges.sort_by_key(|e| (e.wake_offset, e.target_task_id.clone()));
    let tasks: Vec<_> = states
        .into_iter()
        .map(|(task_id, s)| TaskReport {
            task_id,
            polls: s.polls,
            wakes: s.wakes,
            redundant_wakes: s.redundant,
            self_wakes: s.self_wakes,
            no_progress_yields: s.no_progress,
            completed: s.completed,
            wake_to_poll: s.evidence,
            event_offsets: s.offsets,
        })
        .collect();
    let mut task_churn_ranking: Vec<_> = tasks
        .iter()
        .map(|t| Ranking {
            id: t.task_id.clone(),
            churn: t.redundant_wakes + t.no_progress_yields,
        })
        .collect();
    sort_rank(&mut task_churn_ranking);
    let mut resource_churn_ranking: Vec<_> = resources
        .into_iter()
        .map(|(id, churn)| Ranking { id, churn })
        .collect();
    sort_rank(&mut resource_churn_ranking);
    let critical_chain = critical_chain(&edges);
    Report {
        schema_version: SCHEMA_VERSION,
        events_read: events.len() as u64,
        tasks,
        wake_graph: edges,
        task_churn_ranking,
        resource_churn_ranking,
        critical_chain,
        diagnostics,
    }
}
fn sort_rank(rows: &mut [Ranking]) {
    rows.sort_by(|a, b| b.churn.cmp(&a.churn).then_with(|| a.id.cmp(&b.id)));
}
fn critical_chain(edges: &[WakeEdge]) -> Vec<String> {
    let mut next: BTreeMap<String, String> = BTreeMap::new();
    for e in edges {
        if let Some(src) = &e.source_task_id {
            next.entry(src.clone())
                .or_insert_with(|| e.target_task_id.clone());
        }
    }
    let nodes: BTreeSet<_> = edges
        .iter()
        .flat_map(|e| {
            e.source_task_id
                .iter()
                .cloned()
                .chain(std::iter::once(e.target_task_id.clone()))
        })
        .collect();
    let mut best = Vec::new();
    for start in nodes {
        let mut chain = vec![start];
        let mut seen = BTreeSet::new();
        while let Some(n) = next.get(chain.last().unwrap()) {
            if !seen.insert(n.clone()) {
                break;
            }
            chain.push(n.clone());
        }
        if chain.len() > best.len() {
            best = chain;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_wakes_are_attributed_and_deterministic() {
        let input=b"{\"schema_version\":1,\"timestamp_ns\":1,\"task_id\":\"t\",\"event\":\"wake\",\"source_task_id\":\"t\",\"resource_id\":\"io\"}\n{\"schema_version\":1,\"timestamp_ns\":2,\"task_id\":\"t\",\"event\":\"wake\",\"source_task_id\":\"t\",\"resource_id\":\"io\"}\n{\"schema_version\":1,\"timestamp_ns\":8,\"task_id\":\"t\",\"event\":\"poll_start\"}\n";
        let r = analyze(&input[..], Limits::default()).unwrap();
        let t = &r.tasks[0];
        assert_eq!(t.redundant_wakes, 1);
        assert_eq!(t.self_wakes, 2);
        assert_eq!(t.wake_to_poll[0].delay_ns, 7);
        assert_eq!(r.wake_graph.len(), 2);
    }
    #[test]
    fn rejects_out_of_order_and_bounds_input() {
        let input=b"{\"schema_version\":1,\"timestamp_ns\":9,\"task_id\":\"t\",\"event\":\"spawn\"}\n{\"schema_version\":1,\"timestamp_ns\":2,\"task_id\":\"t\",\"event\":\"complete\"}\n";
        let r = analyze(&input[..], Limits::default()).unwrap();
        assert_eq!(r.diagnostics.len(), 1);
        assert!(r.diagnostics[0].message.contains("out-of-order"));
    }
}
