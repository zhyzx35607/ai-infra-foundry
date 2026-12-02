use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_RECORDS: usize = 1_000_000;
pub const MAX_FRAMES_PER_SAMPLE: usize = 256;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TimestampUnit {
    Ns,
    Us,
    Ms,
}
impl TimestampUnit {
    fn nanos(self) -> u64 {
        match self {
            Self::Ns => 1,
            Self::Us => 1_000,
            Self::Ms => 1_000_000,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Profile {
    pub schema_version: u32,
    pub timestamp_unit: TimestampUnit,
    #[serde(default)]
    pub transitions: Vec<Transition>,
    #[serde(default)]
    pub samples: Vec<Sample>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Transition {
    pub timestamp: u64,
    pub task_id: String,
    pub kind: TransitionKind,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub task_name: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Spawn,
    Resume,
    Suspend,
    Complete,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Sample {
    pub timestamp: u64,
    pub thread_id: String,
    #[serde(default)]
    pub task_id: Option<String>,
    pub frames: Vec<String>,
    /// Nanoseconds represented by this sample. Defaults to one when absent.
    #[serde(default = "one")]
    pub weight: u64,
}
fn one() -> u64 {
    1
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub timestamp: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FoldedStack {
    pub stack: String,
    pub running_ns: u64,
    pub waiting_ns: u64,
    pub samples: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub folded: Vec<FoldedStack>,
    pub diagnostics: Vec<Diagnostic>,
    pub totals: Totals,
}

#[derive(Clone, Debug, Serialize)]
pub struct Totals {
    pub running_ns: u64,
    pub waiting_ns: u64,
    pub samples: u64,
}

#[derive(Default)]
struct TaskState {
    parent: Option<String>,
    name: String,
    running_thread: Option<String>,
    last_suspend: Option<u64>,
    seen: bool,
    completed: bool,
}

pub fn read_profile<R: Read>(reader: R) -> Result<Profile, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err("input exceeds 64 MiB limit".into());
    }
    let profile: Profile = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    validate(&profile)?;
    Ok(profile)
}

pub fn validate(profile: &Profile) -> Result<(), String> {
    if profile.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "unsupported schema_version {}",
            profile.schema_version
        ));
    }
    if profile
        .transitions
        .len()
        .saturating_add(profile.samples.len())
        > MAX_RECORDS
    {
        return Err("record count exceeds 1,000,000 limit".into());
    }
    for sample in &profile.samples {
        if sample.frames.len() > MAX_FRAMES_PER_SAMPLE {
            return Err("sample exceeds 256 frame limit".into());
        }
        if sample.thread_id.is_empty()
            || sample
                .frames
                .iter()
                .any(|s| s.is_empty() || s.contains(';'))
        {
            return Err(
                "thread IDs and frames must be nonempty, and frames cannot contain semicolons"
                    .into(),
            );
        }
        if sample.weight == 0 {
            return Err("sample weight must be positive".into());
        }
    }
    for transition in &profile.transitions {
        if transition.task_id.is_empty()
            || transition.task_id.contains(';')
            || transition
                .task_name
                .as_ref()
                .is_some_and(|name| name.is_empty() || name.contains(';'))
        {
            return Err("task IDs and names must be nonempty and cannot contain semicolons".into());
        }
    }
    Ok(())
}

pub fn merge(profile: &Profile) -> Result<Report, String> {
    validate(profile)?;
    let scale = profile.timestamp_unit.nanos();
    let mut diagnostics = Vec::new();
    let mut events: Vec<(u64, usize, &Transition)> = profile
        .transitions
        .iter()
        .enumerate()
        .map(|(i, e)| (e.timestamp, i, e))
        .collect();
    for pair in profile.transitions.windows(2) {
        if pair[1].timestamp < pair[0].timestamp {
            diagnostics.push(diag(
                "out_of_order_transition",
                "transition input is not timestamp ordered",
                Some(pair[1].timestamp),
            ));
        }
    }
    events.sort_by_key(|(ts, index, _)| (*ts, *index));
    let mut tasks: HashMap<String, TaskState> = HashMap::new();
    let mut threads: HashMap<String, String> = HashMap::new();
    let mut waits: BTreeMap<String, u64> = BTreeMap::new();
    let mut seen_events: HashSet<(String, TransitionKind, u64)> = HashSet::new();
    for (timestamp, _, event) in events {
        let task = tasks.entry(event.task_id.clone()).or_default();
        if !seen_events.insert((event.task_id.clone(), event.kind, timestamp)) {
            diagnostics.push(diag(
                "duplicate_transition",
                "duplicate transition ignored",
                Some(timestamp),
            ));
            continue;
        }
        match event.kind {
            TransitionKind::Spawn => {
                if task.seen {
                    diagnostics.push(diag(
                        "duplicate_spawn",
                        "task spawned more than once",
                        Some(timestamp),
                    ));
                    continue;
                }
                task.seen = true;
                task.parent = event.parent_id.clone();
                task.name = event
                    .task_name
                    .clone()
                    .unwrap_or_else(|| event.task_id.clone());
            }
            TransitionKind::Resume => {
                if !task.seen {
                    diagnostics.push(diag(
                        "missing_spawn",
                        "resume has no preceding spawn",
                        Some(timestamp),
                    ));
                    task.seen = true;
                    task.parent = event.parent_id.clone();
                    task.name = event
                        .task_name
                        .clone()
                        .unwrap_or_else(|| event.task_id.clone());
                }
                if task.completed {
                    diagnostics.push(diag(
                        "resume_after_complete",
                        "completed task resumed",
                        Some(timestamp),
                    ));
                    continue;
                }
                let thread = event.thread_id.clone().unwrap_or_default();
                if thread.is_empty() {
                    diagnostics.push(diag(
                        "missing_thread",
                        "resume has no thread_id",
                        Some(timestamp),
                    ));
                    continue;
                }
                if let Some(previous) = task.running_thread.replace(thread.clone()) {
                    diagnostics.push(diag(
                        "duplicate_resume",
                        "running task resumed again without suspension",
                        Some(timestamp),
                    ));
                    threads.remove(&previous);
                }
                let conflict =
                    if let Some(other) = threads.insert(thread.clone(), event.task_id.clone()) {
                        if other != event.task_id {
                            diagnostics.push(diag(
                                "thread_task_conflict",
                                "thread already runs another task",
                                Some(timestamp),
                            ));
                            Some(other)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                if let Some(start) = task.last_suspend.take() {
                    let wait = timestamp.saturating_sub(start).saturating_mul(scale);
                    let total_wait = waits.entry(event.task_id.clone()).or_default();
                    *total_wait = total_wait.saturating_add(wait);
                }
                if let Some(other) = conflict {
                    if let Some(other_task) = tasks.get_mut(&other) {
                        other_task.running_thread = None;
                    }
                }
            }
            TransitionKind::Suspend => {
                if !task.seen || task.running_thread.is_none() {
                    diagnostics.push(diag(
                        "missing_resume",
                        "suspend has no active resume",
                        Some(timestamp),
                    ));
                    continue;
                }
                let thread = task.running_thread.take().unwrap();
                threads.remove(&thread);
                task.last_suspend = Some(timestamp);
            }
            TransitionKind::Complete => {
                if let Some(thread) = task.running_thread.take() {
                    threads.remove(&thread);
                }
                if task.last_suspend.take().is_some() {
                    diagnostics.push(diag(
                        "incomplete_wait",
                        "task completed while suspended",
                        Some(timestamp),
                    ));
                }
                task.completed = true;
            }
        }
    }
    let mut sorted_samples: Vec<(usize, &Sample)> = profile.samples.iter().enumerate().collect();
    sorted_samples.sort_by_key(|(index, s)| (s.timestamp, *index));
    let inferred_tasks = infer_sample_tasks(profile);
    let mut totals = Totals {
        running_ns: 0,
        waiting_ns: 0,
        samples: 0,
    };
    let mut folded: BTreeMap<String, FoldedStack> = BTreeMap::new();
    for (sample_index, sample) in sorted_samples {
        let task_id = sample
            .task_id
            .clone()
            .or_else(|| inferred_tasks.get(&sample_index).cloned());
        let mut logical = Vec::new();
        if let Some(id) = task_id.as_ref() {
            let mut cursor = Some(id.as_str());
            let mut path = Vec::new();
            let mut visited = HashSet::new();
            while let Some(current) = cursor {
                if !visited.insert(current) {
                    diagnostics.push(diag(
                        "task_parent_cycle",
                        "task parent cycle encountered",
                        Some(sample.timestamp),
                    ));
                    break;
                }
                let Some(state) = tasks.get(current) else {
                    diagnostics.push(diag(
                        "unknown_task",
                        "sample references unknown task",
                        Some(sample.timestamp),
                    ));
                    break;
                };
                path.push(state.name.clone());
                cursor = state.parent.as_deref();
            }
            path.reverse();
            logical.extend(path);
        }
        logical.extend(sample.frames.iter().cloned());
        let key = logical.join(";");
        let entry = folded.entry(key.clone()).or_insert(FoldedStack {
            stack: key,
            running_ns: 0,
            waiting_ns: 0,
            samples: 0,
        });
        entry.running_ns = entry.running_ns.saturating_add(sample.weight);
        entry.samples = entry.samples.saturating_add(1);
        totals.running_ns = totals.running_ns.saturating_add(sample.weight);
        totals.samples += 1;
    }
    for (task_id, wait_ns) in waits {
        if !tasks.contains_key(&task_id) {
            continue;
        }
        let mut path = Vec::new();
        let mut cursor = Some(task_id.as_str());
        let mut visited = HashSet::new();
        while let Some(current) = cursor {
            if !visited.insert(current) {
                break;
            }
            let Some(state) = tasks.get(current) else {
                break;
            };
            path.push(state.name.clone());
            cursor = state.parent.as_deref();
        }
        path.reverse();
        path.push("[suspended]".into());
        let key = path.join(";");
        let entry = folded.entry(key.clone()).or_insert(FoldedStack {
            stack: key,
            running_ns: 0,
            waiting_ns: 0,
            samples: 0,
        });
        entry.waiting_ns = entry.waiting_ns.saturating_add(wait_ns);
        totals.waiting_ns = totals.waiting_ns.saturating_add(wait_ns);
    }
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        folded: folded.into_values().collect(),
        diagnostics,
        totals,
    })
}

/// Resolve each sample against the latest transition at or before its timestamp.
/// This is separate from validation so malformed transitions still produce a useful
/// sample attribution while their diagnostics remain visible in the report.
fn infer_sample_tasks(profile: &Profile) -> HashMap<usize, String> {
    let mut transitions: Vec<(u64, usize, &Transition)> = profile
        .transitions
        .iter()
        .enumerate()
        .map(|(index, event)| (event.timestamp, index, event))
        .collect();
    transitions.sort_by_key(|(timestamp, index, _)| (*timestamp, *index));
    let mut samples: Vec<(usize, &Sample)> = profile.samples.iter().enumerate().collect();
    samples.sort_by_key(|(index, sample)| (sample.timestamp, *index));
    let mut active: HashMap<String, String> = HashMap::new();
    let mut result = HashMap::new();
    let mut event_index = 0;
    for (sample_index, sample) in samples {
        while event_index < transitions.len() && transitions[event_index].0 <= sample.timestamp {
            let event = transitions[event_index].2;
            match event.kind {
                TransitionKind::Resume => {
                    if let Some(thread) = &event.thread_id {
                        active.insert(thread.clone(), event.task_id.clone());
                    }
                }
                TransitionKind::Suspend | TransitionKind::Complete => {
                    if let Some(thread) = &event.thread_id {
                        if active
                            .get(thread)
                            .is_some_and(|task| task == &event.task_id)
                        {
                            active.remove(thread);
                        }
                    } else {
                        active.retain(|_, task| task != &event.task_id);
                    }
                }
                TransitionKind::Spawn => {}
            }
            event_index += 1;
        }
        if let Some(task) = active.get(&sample.thread_id) {
            result.insert(sample_index, task.clone());
        }
    }
    result
}

fn diag(code: &str, message: &str, timestamp: Option<u64>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        message: message.into(),
        timestamp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transition(
        timestamp: u64,
        task_id: &str,
        kind: TransitionKind,
        thread_id: Option<&str>,
    ) -> Transition {
        Transition {
            timestamp,
            task_id: task_id.into(),
            kind,
            parent_id: None,
            task_name: None,
            thread_id: thread_id.map(str::to_owned),
        }
    }

    #[test]
    fn nested_tasks_survive_thread_migration_and_attribute_wait_separately() {
        let mut parent = transition(0, "parent", TransitionKind::Spawn, None);
        parent.task_name = Some("request".into());
        let mut child = transition(1, "child", TransitionKind::Spawn, None);
        child.parent_id = Some("parent".into());
        child.task_name = Some("fetch".into());
        let profile = Profile {
            schema_version: SCHEMA_VERSION,
            timestamp_unit: TimestampUnit::Ms,
            transitions: vec![
                parent,
                child,
                transition(2, "child", TransitionKind::Resume, Some("worker-a")),
                transition(5, "child", TransitionKind::Suspend, Some("worker-a")),
                transition(9, "child", TransitionKind::Resume, Some("worker-b")),
                transition(12, "child", TransitionKind::Complete, Some("worker-b")),
            ],
            samples: vec![
                Sample {
                    timestamp: 3,
                    thread_id: "worker-a".into(),
                    task_id: None,
                    frames: vec!["decode".into()],
                    weight: 7,
                },
                Sample {
                    timestamp: 10,
                    thread_id: "worker-b".into(),
                    task_id: None,
                    frames: vec!["decode".into()],
                    weight: 11,
                },
            ],
        };
        let report = merge(&profile).unwrap();
        let running = report
            .folded
            .iter()
            .find(|row| row.stack == "request;fetch;decode")
            .unwrap();
        assert_eq!(running.running_ns, 18);
        assert_eq!(report.totals.waiting_ns, 4_000_000);
        let waiting = report
            .folded
            .iter()
            .find(|row| row.stack == "request;fetch;[suspended]")
            .unwrap();
        assert_eq!(waiting.waiting_ns, 4_000_000);
    }

    #[test]
    fn malformed_and_out_of_order_transitions_are_reported_without_nondeterminism() {
        let profile = Profile {
            schema_version: SCHEMA_VERSION,
            timestamp_unit: TimestampUnit::Ns,
            transitions: vec![
                transition(1, "t", TransitionKind::Suspend, Some("w")),
                transition(8, "t", TransitionKind::Suspend, Some("w")),
                transition(2, "t", TransitionKind::Spawn, None),
                transition(4, "t", TransitionKind::Resume, Some("w")),
                transition(4, "t", TransitionKind::Resume, Some("w")),
            ],
            samples: vec![Sample {
                timestamp: 5,
                thread_id: "w".into(),
                task_id: None,
                frames: vec!["step".into()],
                weight: 2,
            }],
        };
        let first = serde_json::to_vec(&merge(&profile).unwrap()).unwrap();
        let second = serde_json::to_vec(&merge(&profile).unwrap()).unwrap();
        assert_eq!(first, second);
        let report = merge(&profile).unwrap();
        let codes: HashSet<_> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains("out_of_order_transition"));
        assert!(codes.contains("missing_resume"));
        assert!(codes.contains("duplicate_transition"));
    }
}
