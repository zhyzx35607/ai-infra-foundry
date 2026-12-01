pub mod events;
pub mod synthetic;

use events::{Event, EventKind};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, serde::Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub task: Option<String>,
    pub timestamp: Option<u64>,
}
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct TaskStats {
    pub runnable_ns: u64,
    pub await_ns: u64,
    pub resource_ns: u64,
}
#[derive(Clone, Debug, serde::Serialize)]
pub struct Analysis {
    pub critical_path_ns: u64,
    pub critical_tasks: Vec<String>,
    pub task_stats: BTreeMap<String, TaskStats>,
    pub resource_wait_ns: BTreeMap<String, u64>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Default)]
struct Span {
    start: Option<u64>,
    finish: Option<u64>,
    last: Option<u64>,
    parent: Option<String>,
    await_start: Option<(u64, String)>,
    resource_start: Option<(u64, String)>,
    await_ns: u64,
    resource_ns: u64,
    await_targets: Vec<String>,
}

/// Reconstructs task spans and waits from timestamp-ordered events. Critical path weights each
/// task by its measured runnable and blocked durations, then follows parent/await dependencies.
pub fn analyze(events: &[Event]) -> Analysis {
    let mut spans: HashMap<String, Span> = HashMap::new();
    let mut diagnostics = Vec::new();
    let mut waits: BTreeMap<String, u64> = BTreeMap::new();
    let mut previous = 0;
    for e in events {
        if e.timestamp < previous {
            diagnostics.push(diag(
                "clock_order",
                format!(
                    "timestamp {} precedes prior event {}",
                    e.timestamp, previous
                ),
                Some(&e.task),
                Some(e.timestamp),
            ));
        }
        previous = e.timestamp;
        let s = spans.entry(e.task.clone()).or_default();
        if s.last.is_some_and(|t| e.timestamp < t) {
            diagnostics.push(diag(
                "task_clock_order",
                "task event timestamp moved backwards",
                Some(&e.task),
                Some(e.timestamp),
            ));
        }
        s.last = Some(e.timestamp);
        match &e.kind {
            EventKind::Spawn { parent } => {
                if s.parent.is_some() || s.start.is_some() {
                    diagnostics.push(diag(
                        "duplicate_task",
                        "task spawned more than once",
                        Some(&e.task),
                        Some(e.timestamp),
                    ));
                }
                s.parent = parent.clone();
            }
            EventKind::Start => {
                if s.start.replace(e.timestamp).is_some() {
                    diagnostics.push(diag(
                        "duplicate_start",
                        "task started more than once",
                        Some(&e.task),
                        Some(e.timestamp),
                    ));
                }
            }
            EventKind::Finish => {
                if s.finish.replace(e.timestamp).is_some() {
                    diagnostics.push(diag(
                        "duplicate_finish",
                        "task finished more than once",
                        Some(&e.task),
                        Some(e.timestamp),
                    ));
                }
            }
            EventKind::AwaitStart { target } => {
                if s.await_start
                    .replace((e.timestamp, target.clone()))
                    .is_some()
                {
                    diagnostics.push(diag(
                        "nested_await",
                        "await started before previous await ended",
                        Some(&e.task),
                        Some(e.timestamp),
                    ));
                }
            }
            EventKind::AwaitEnd { target } => match s.await_start.take() {
                Some((t, expected)) if expected == *target => {
                    s.await_ns = s.await_ns.saturating_add(e.timestamp.saturating_sub(t));
                    s.await_targets.push(target.clone());
                }
                Some((t, expected)) => {
                    diagnostics.push(diag(
                        "await_mismatch",
                        format!("await ended for {target}, expected {expected}"),
                        Some(&e.task),
                        Some(e.timestamp),
                    ));
                    s.await_start = Some((t, expected));
                }
                None => diagnostics.push(diag(
                    "orphan_await_end",
                    "await ended without start",
                    Some(&e.task),
                    Some(e.timestamp),
                )),
            },
            EventKind::ResourceWait { resource } => {
                s.resource_start = Some((e.timestamp, resource.clone()));
            }
            EventKind::ResourceAcquire { resource } => {
                if let Some((t, r)) = s.resource_start.take() {
                    if r == *resource {
                        let d = e.timestamp.saturating_sub(t);
                        s.resource_ns = s.resource_ns.saturating_add(d);
                        *waits.entry(resource.clone()).or_default() += d;
                    } else {
                        diagnostics.push(diag(
                            "resource_mismatch",
                            format!("acquired {resource}, waited for {r}"),
                            Some(&e.task),
                            Some(e.timestamp),
                        ));
                    }
                }
            }
            EventKind::ResourceRelease { .. } => {}
        }
    }
    let mut stats = BTreeMap::new();
    let mut deps: HashMap<String, Vec<String>> = HashMap::new();
    for (id, s) in &spans {
        for target in s
            .await_targets
            .iter()
            .chain(s.await_start.iter().map(|(_, target)| target))
        {
            if spans.contains_key(target) {
                deps.entry(id.clone()).or_default().push(target.clone());
            } else {
                diagnostics.push(diag(
                    "orphan_await",
                    format!("await target {target} does not exist"),
                    Some(id),
                    s.last,
                ));
            }
        }
        if let Some((_, target)) = &s.await_start {
            diagnostics.push(diag(
                "incomplete_await",
                format!("await of {target} was never ended"),
                Some(id),
                s.last,
            ));
        }
        let (Some(start), Some(end)) = (s.start, s.finish) else {
            diagnostics.push(diag(
                "incomplete_span",
                format!("task {id} lacks a start or finish"),
                Some(id),
                None,
            ));
            continue;
        };
        if end < start {
            diagnostics.push(diag(
                "clock_order",
                "task finishes before it starts",
                Some(id),
                Some(end),
            ));
            continue;
        }
        let total = end - start;
        let blocked = s.await_ns.min(total);
        let resource = s.resource_ns.min(total - blocked);
        stats.insert(
            id.clone(),
            TaskStats {
                runnable_ns: total - blocked - resource,
                await_ns: blocked,
                resource_ns: resource,
            },
        );
        if let Some(p) = &s.parent {
            if !spans.contains_key(p) {
                diagnostics.push(diag(
                    "orphan_parent",
                    format!("parent task {p} does not exist"),
                    Some(id),
                    None,
                ));
            }
        }
    }
    for (id, s) in &spans {
        if let Some((_, r)) = &s.resource_start {
            diagnostics.push(diag(
                "incomplete_resource_wait",
                format!("wait for {r} was never acquired"),
                Some(id),
                s.last,
            ));
        }
    }
    // Longest weighted dependency path via DFS, with visiting-set cycle detection.
    let mut memo = HashMap::new();
    let mut visiting = BTreeSet::new();
    let mut cycle_tasks = BTreeSet::new();
    fn longest(
        n: &str,
        stats: &BTreeMap<String, TaskStats>,
        deps: &HashMap<String, Vec<String>>,
        memo: &mut HashMap<String, (u64, Vec<String>)>,
        vis: &mut BTreeSet<String>,
        cycles: &mut BTreeSet<String>,
    ) -> (u64, Vec<String>) {
        if let Some(x) = memo.get(n) {
            return x.clone();
        }
        if !vis.insert(n.into()) {
            cycles.insert(n.into());
            return (0, vec![]);
        }
        let own = stats.get(n).map_or(0, |s| s.runnable_ns + s.resource_ns);
        let mut best = (0, vec![]);
        for d in deps.get(n).into_iter().flatten() {
            let x = longest(d, stats, deps, memo, vis, cycles);
            if x.0 > best.0 {
                best = x
            }
        }
        vis.remove(n);
        let mut path = vec![n.into()];
        path.extend(best.1);
        let out = (own + best.0, path);
        memo.insert(n.into(), out.clone());
        out
    }
    let mut keys: Vec<_> = spans.keys().cloned().collect();
    keys.sort();
    let mut critical = (0, vec![]);
    for k in keys {
        let x = longest(
            &k,
            &stats,
            &deps,
            &mut memo,
            &mut visiting,
            &mut cycle_tasks,
        );
        if x.0 > critical.0 || (x.0 == critical.0 && x.1.len() > critical.1.len()) {
            critical = x
        }
    }
    for id in cycle_tasks {
        diagnostics.push(diag(
            "wait_cycle",
            format!("dependency cycle includes task {id}"),
            Some(&id),
            None,
        ));
    }
    diagnostics
        .sort_by(|a, b| (&a.code, &a.task, a.timestamp).cmp(&(&b.code, &b.task, b.timestamp)));
    Analysis {
        critical_path_ns: critical.0,
        critical_tasks: critical.1,
        task_stats: stats,
        resource_wait_ns: waits,
        diagnostics,
    }
}
fn diag(
    code: &str,
    message: impl Into<String>,
    task: Option<&str>,
    timestamp: Option<u64>,
) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        message: message.into(),
        task: task.map(str::to_owned),
        timestamp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synthetic::{generate, Scenario};

    #[test]
    fn attributes_known_waits_and_finds_await_cycle() {
        let contention = analyze(&generate(Scenario::Contention));
        assert_eq!(contention.resource_wait_ns.get("db"), Some(&5));
        let worker = &contention.task_stats["worker"];
        assert_eq!(worker.resource_ns, 5);
        assert_eq!(worker.await_ns, 0);
        assert_eq!(contention.critical_path_ns, 15);
        assert_eq!(contention.critical_tasks, vec!["root", "worker"]);

        let starvation = analyze(&generate(Scenario::Starvation));
        assert_eq!(starvation.resource_wait_ns.get("queue"), Some(&18));
        assert_eq!(starvation.task_stats["request"].resource_ns, 18);

        let cycle = analyze(&generate(Scenario::AwaitCycle));
        assert!(cycle.diagnostics.iter().any(|d| d.code == "wait_cycle"));
        assert!(cycle
            .diagnostics
            .iter()
            .any(|d| d.code == "incomplete_span"));
    }
}
