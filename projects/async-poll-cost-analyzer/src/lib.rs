use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{BufRead, Read},
};

pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub version: u32,
    pub timestamp_ns: u64,
    pub task: String,
    pub event: String,
    #[serde(default)]
    pub progress: Option<bool>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EventKind {
    Create,
    PollStart,
    PollEnd { progress: bool },
    Wake,
    Park,
    Complete,
}

impl Event {
    fn kind(self) -> Result<EventKind, String> {
        match (self.event.as_str(), self.progress) {
            ("create", None) => Ok(EventKind::Create),
            ("poll_start", None) => Ok(EventKind::PollStart),
            ("poll_end", Some(progress)) => Ok(EventKind::PollEnd { progress }),
            ("wake", None) => Ok(EventKind::Wake),
            ("park", None) => Ok(EventKind::Park),
            ("complete", None) => Ok(EventKind::Complete),
            (name, _) => Err(format!("invalid event variant or fields for {name}")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_line_bytes: usize,
    pub max_events: usize,
    pub max_tasks: usize,
    pub max_timestamp_ns: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_line_bytes: 64 * 1024,
            max_events: 1_000_000,
            max_tasks: 100_000,
            max_timestamp_ns: u64::MAX,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TaskReport {
    pub task: String,
    pub polls: u64,
    pub poll_time_ns: u64,
    pub wake_to_poll_delays_ns: Vec<u64>,
    pub redundant_wakes: u64,
    pub polls_without_progress: u64,
    pub scheduler_gaps_ns: Vec<u64>,
    pub score: u64,
    pub evidence: Vec<String>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Quantiles {
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub format_version: u32,
    pub tasks: Vec<TaskReport>,
    pub aggregate: Aggregate,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Aggregate {
    pub task_count: usize,
    pub poll_count: u64,
    pub poll_duration_ns: Quantiles,
    pub wake_to_poll_delay_ns: Quantiles,
    pub scheduler_gap_ns: Quantiles,
}

#[derive(Default)]
struct TaskState {
    created: bool,
    completed: bool,
    in_poll: Option<u64>,
    pending_wake: Option<u64>,
    parked: bool,
    last_poll_end: Option<u64>,
    polls: u64,
    poll_time: u64,
    delays: Vec<u64>,
    redundant: u64,
    no_progress: u64,
    gaps: Vec<u64>,
    durations: Vec<u64>,
}

fn invalid(line: usize, why: impl std::fmt::Display) -> String {
    format!("line {line}: {why}")
}

pub fn analyze<R: Read>(input: R, limits: &Limits) -> Result<Report, String> {
    if limits.max_line_bytes == 0 || limits.max_events == 0 || limits.max_tasks == 0 {
        return Err("limits must be positive".into());
    }
    let mut reader = std::io::BufReader::new(input).take(limits.max_bytes as u64 + 1);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > limits.max_bytes {
        return Err("input exceeds byte limit".into());
    }
    let mut states: BTreeMap<String, TaskState> = BTreeMap::new();
    let mut event_count = 0usize;
    let mut global_time = 0u64;
    for (i, raw) in bytes.split(|b| *b == b'\n').enumerate() {
        if raw.is_empty() {
            continue;
        }
        let line = i + 1;
        if raw.len() > limits.max_line_bytes {
            return Err(invalid(line, "line exceeds byte limit"));
        }
        event_count += 1;
        if event_count > limits.max_events {
            return Err(invalid(line, "event count exceeds limit"));
        }
        let event: Event = serde_json::from_slice(raw).map_err(|e| invalid(line, e))?;
        let kind = event.clone().kind().map_err(|e| invalid(line, e))?;
        if event.version != FORMAT_VERSION {
            return Err(invalid(
                line,
                format!("unsupported version {}", event.version),
            ));
        }
        if event.task.is_empty() || event.task.len() > 256 {
            return Err(invalid(line, "task id must contain 1..=256 bytes"));
        }
        if event.timestamp_ns > limits.max_timestamp_ns {
            return Err(invalid(line, "timestamp exceeds limit"));
        }
        if event.timestamp_ns < global_time {
            return Err(invalid(line, "timestamps must be globally nondecreasing"));
        }
        global_time = event.timestamp_ns;
        if !states.contains_key(&event.task) && states.len() >= limits.max_tasks {
            return Err(invalid(line, "task count exceeds limit"));
        }
        let s = states.entry(event.task.clone()).or_default();
        if !s.created && !matches!(kind, EventKind::Create) {
            return Err(invalid(line, "task event precedes create"));
        }
        if s.completed {
            return Err(invalid(line, "event follows completion"));
        }
        match kind {
            EventKind::Create => {
                if s.created {
                    return Err(invalid(line, "duplicate create"));
                }
                s.created = true;
            }
            EventKind::PollStart => {
                if s.in_poll.is_some() {
                    return Err(invalid(line, "nested poll start"));
                }
                if let Some(wake) = s.pending_wake.take() {
                    s.delays.push(event.timestamp_ns - wake);
                }
                if let Some(end) = s.last_poll_end {
                    s.gaps.push(event.timestamp_ns - end);
                }
                s.in_poll = Some(event.timestamp_ns);
                s.parked = false;
            }
            EventKind::PollEnd { progress } => {
                let start = s
                    .in_poll
                    .take()
                    .ok_or_else(|| invalid(line, "poll end without start"))?;
                let duration = event
                    .timestamp_ns
                    .checked_sub(start)
                    .ok_or_else(|| invalid(line, "poll end precedes start"))?;
                s.poll_time = s
                    .poll_time
                    .checked_add(duration)
                    .ok_or_else(|| invalid(line, "poll duration overflow"))?;
                s.durations.push(duration);
                s.polls += 1;
                if !progress {
                    s.no_progress += 1;
                }
                s.last_poll_end = Some(event.timestamp_ns);
            }
            EventKind::Wake => {
                if s.in_poll.is_some() {
                    return Err(invalid(line, "wake during poll"));
                }
                if s.pending_wake.is_some() {
                    s.redundant += 1;
                } else {
                    s.pending_wake = Some(event.timestamp_ns);
                }
                s.parked = false;
            }
            EventKind::Park => {
                if s.in_poll.is_some() {
                    return Err(invalid(line, "park during poll"));
                }
                if s.parked {
                    return Err(invalid(line, "duplicate park"));
                }
                s.parked = true;
            }
            EventKind::Complete => {
                if s.in_poll.is_some() {
                    return Err(invalid(line, "completion during poll"));
                }
                s.completed = true;
            }
        }
    }
    for (id, s) in &states {
        if !s.created || s.in_poll.is_some() {
            return Err(format!(
                "incomplete trace for task {id}: missing create or poll end"
            ));
        }
    }
    let mut reports = Vec::new();
    let mut all_duration = Vec::new();
    let mut all_delays = Vec::new();
    let mut all_gaps = Vec::new();
    let mut total_polls = 0;
    for (task, s) in states {
        total_polls += s.polls;
        all_duration.extend(s.durations);
        all_delays.extend(s.delays.iter().copied());
        all_gaps.extend(s.gaps.iter().copied());
        let score = s.redundant.saturating_mul(10)
            + s.no_progress.saturating_mul(2)
            + s.gaps.iter().filter(|v| **v >= 1_000_000).count() as u64 * 3;
        let mut evidence = Vec::new();
        if s.redundant > 0 {
            evidence.push(format!("{} redundant wake(s)", s.redundant));
        }
        if s.no_progress > 0 {
            evidence.push(format!("{} poll(s) reported no progress", s.no_progress));
        }
        if s.gaps.iter().any(|v| *v >= 1_000_000) {
            evidence.push("scheduler gap at least 1 ms".into());
        }
        reports.push(TaskReport {
            task,
            polls: s.polls,
            poll_time_ns: s.poll_time,
            wake_to_poll_delays_ns: s.delays,
            redundant_wakes: s.redundant,
            polls_without_progress: s.no_progress,
            scheduler_gaps_ns: s.gaps,
            score,
            evidence,
        });
    }
    reports.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.poll_time_ns.cmp(&a.poll_time_ns))
            .then_with(|| a.task.cmp(&b.task))
    });
    Ok(Report {
        format_version: FORMAT_VERSION,
        aggregate: Aggregate {
            task_count: reports.len(),
            poll_count: total_polls,
            poll_duration_ns: quantiles(all_duration),
            wake_to_poll_delay_ns: quantiles(all_delays),
            scheduler_gap_ns: quantiles(all_gaps),
        },
        tasks: reports,
    })
}

fn quantiles(mut values: Vec<u64>) -> Quantiles {
    values.sort_unstable();
    fn at(v: &[u64], p: usize) -> u64 {
        if v.is_empty() {
            0
        } else {
            v[((v.len() - 1) * p).div_ceil(100)]
        }
    }
    Quantiles {
        p50_ns: at(&values, 50),
        p95_ns: at(&values, 95),
        p99_ns: at(&values, 99),
    }
}

pub fn analyze_jsonl<R: BufRead>(reader: R, limits: &Limits) -> Result<Report, String> {
    analyze(reader, limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(s: &str) -> Result<Report, String> {
        analyze(s.as_bytes(), &Limits::default())
    }
    #[test]
    fn reconstructs_and_ranks_wake_storm_deterministically() {
        let trace = "{\"version\":1,\"timestamp_ns\":0,\"task\":\"calm\",\"event\":\"create\"}\n{\"version\":1,\"timestamp_ns\":1,\"task\":\"calm\",\"event\":\"poll_start\"}\n{\"version\":1,\"timestamp_ns\":3,\"task\":\"calm\",\"event\":\"poll_end\",\"progress\":true}\n{\"version\":1,\"timestamp_ns\":4,\"task\":\"storm\",\"event\":\"create\"}\n{\"version\":1,\"timestamp_ns\":5,\"task\":\"storm\",\"event\":\"wake\"}\n{\"version\":1,\"timestamp_ns\":6,\"task\":\"storm\",\"event\":\"wake\"}\n{\"version\":1,\"timestamp_ns\":7,\"task\":\"storm\",\"event\":\"poll_start\"}\n{\"version\":1,\"timestamp_ns\":9,\"task\":\"storm\",\"event\":\"poll_end\",\"progress\":false}\n";
        let a = run(trace).unwrap();
        let b = run(trace).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.tasks[0].task, "storm");
        assert_eq!(a.tasks[0].redundant_wakes, 1);
        assert_eq!(a.aggregate.poll_count, 2);
    }
    #[test]
    fn rejects_impossible_incomplete_and_out_of_bounds_traces() {
        assert!(run("{\"version\":1,\"timestamp_ns\":1,\"task\":\"x\",\"event\":\"poll_end\",\"progress\":false}\n").is_err());
        assert!(run("{\"version\":1,\"timestamp_ns\":1,\"task\":\"x\",\"event\":\"create\"}\n{\"version\":1,\"timestamp_ns\":0,\"task\":\"x\",\"event\":\"park\"}\n").is_err());
        assert!(run("{\"version\":1,\"timestamp_ns\":1,\"task\":\"x\",\"event\":\"create\"}\n{\"version\":1,\"timestamp_ns\":2,\"task\":\"x\",\"event\":\"poll_start\"}\n").is_err());
        let limits = Limits {
            max_timestamp_ns: 1,
            ..Limits::default()
        };
        assert!(analyze(
            "{\"version\":1,\"timestamp_ns\":2,\"task\":\"x\",\"event\":\"create\"}".as_bytes(),
            &limits
        )
        .is_err());
    }
}
