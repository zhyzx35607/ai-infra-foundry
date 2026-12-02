use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub ts_ns: u64,
    pub thread: String,
    pub kind: EventKind,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    ThreadStart,
    ThreadEnd,
    Acquire,
    Release,
    Runnable,
    Scheduled,
    Blocked,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub timestamp_ns: u64,
    pub thread: Option<String>,
    pub detail: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Interval {
    pub start_ns: u64,
    pub end_ns: u64,
    pub thread: String,
    pub state: String,
    pub contending_threads: usize,
    pub score_ns_threads: u128,
}
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct ThreadSummary {
    pub wait_ns: u128,
    pub wait_p50_ns: u128,
    pub wait_p95_ns: u128,
    pub hold_ns: u128,
    pub ownership_p50_ns: u128,
    pub ownership_p95_ns: u128,
    pub handoffs: u64,
    pub contention_ns: u128,
    pub acquire_count: u64,
    pub sample_coverage_ppm: u32,
    pub runnable_blocked_ns: u128,
}
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Report {
    pub threads: BTreeMap<String, ThreadSummary>,
    pub intervals: Vec<Interval>,
    pub diagnostics: Vec<Diagnostic>,
    pub window_start_ns: Option<u64>,
    pub window_end_ns: Option<u64>,
    pub process: ProcessSummary,
}
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct ProcessSummary {
    pub observed_duration_ns: u128,
    pub ownership_ns: u128,
    pub waiting_ns: u128,
    pub runnable_blocked_ns: u128,
    pub unknown_ns: u128,
    pub sample_coverage_ppm: u32,
}
#[derive(Clone, Copy)]
struct PendingAcquire {
    at: u64,
}

#[must_use]
pub fn analyze(events: &[Event]) -> Report {
    analyze_window(events, None, None)
}

#[must_use]
#[allow(clippy::too_many_lines)]
#[allow(clippy::missing_panics_doc)]
pub fn analyze_window(
    events: &[Event],
    window_start: Option<u64>,
    window_end: Option<u64>,
) -> Report {
    let mut report = Report {
        window_start_ns: window_start,
        window_end_ns: window_end,
        ..Report::default()
    };
    let mut ordered: Vec<(usize, &Event)> = events.iter().enumerate().collect();
    if events.windows(2).any(|w| w[1].ts_ns < w[0].ts_ns) {
        report.diagnostics.push(Diagnostic {
            code: "clock_order".into(),
            timestamp_ns: 0,
            thread: None,
            detail: "input timestamps regress; stable timestamp sort applied".into(),
        });
    }
    ordered.sort_by_key(|(i, e)| (e.ts_ns, *i));
    let mut owner: Option<(String, u64)> = None;
    let mut pending: BTreeMap<String, PendingAcquire> = BTreeMap::new();
    let mut runnable: BTreeSet<String> = BTreeSet::new();
    let mut waits: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    let mut holds: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    let mut blocked_intervals: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    let mut blocked_start: BTreeMap<String, u64> = BTreeMap::new();
    let mut last_ts = ordered.first().map_or(0, |(_, e)| e.ts_ns);
    let trace_start = last_ts;
    let mut trace_end = last_ts;
    for (_, e) in ordered {
        trace_end = trace_end.max(e.ts_ns);
        last_ts = e.ts_ns;
        report.threads.entry(e.thread.clone()).or_default();
        match e.kind {
            EventKind::ThreadStart | EventKind::Runnable | EventKind::Scheduled => {
                runnable.insert(e.thread.clone());
            }
            EventKind::ThreadEnd => {
                runnable.remove(&e.thread);
                if let Some(start) = blocked_start.remove(&e.thread) {
                    blocked_intervals
                        .entry(e.thread.clone())
                        .or_default()
                        .push((start, e.ts_ns));
                }
                if pending.remove(&e.thread).is_some() {
                    report.diagnostics.push(diag(
                        "incomplete_wait",
                        e,
                        "pending acquisition ended with thread",
                    ));
                }
                if owner.as_ref().is_some_and(|(t, _)| t == &e.thread) {
                    close_owner(
                        &mut report,
                        &mut holds,
                        owner.take().unwrap(),
                        e.ts_ns,
                        &runnable,
                        window_start,
                        window_end,
                    );
                }
            }
            EventKind::Blocked => {
                runnable.remove(&e.thread);
                blocked_start.entry(e.thread.clone()).or_insert(e.ts_ns);
            }
            EventKind::Acquire => {
                runnable.insert(e.thread.clone());
                if let Some(start) = blocked_start.remove(&e.thread) {
                    blocked_intervals
                        .entry(e.thread.clone())
                        .or_default()
                        .push((start, e.ts_ns));
                }
                if pending
                    .insert(e.thread.clone(), PendingAcquire { at: e.ts_ns })
                    .is_some()
                {
                    report.diagnostics.push(diag(
                        "duplicate_acquire",
                        e,
                        "replaced unmatched acquire",
                    ));
                }
                report.threads.get_mut(&e.thread).unwrap().acquire_count += 1;
                if owner.is_none() {
                    grant(
                        &mut report,
                        &mut owner,
                        &mut pending,
                        &mut waits,
                        &e.thread,
                        e.ts_ns,
                    );
                }
            }
            EventKind::Release => {
                if owner.as_ref().is_some_and(|(t, _)| t == &e.thread) {
                    close_owner(
                        &mut report,
                        &mut holds,
                        owner.take().unwrap(),
                        e.ts_ns,
                        &runnable,
                        window_start,
                        window_end,
                    );
                } else {
                    report
                        .diagnostics
                        .push(diag("unmatched_release", e, "release by non-owner"));
                    pending.remove(&e.thread);
                }
            }
        }
        if owner.is_none() {
            if let Some(next) = pending
                .iter()
                .min_by_key(|(name, p)| (p.at, *name))
                .map(|(n, _)| n.clone())
            {
                grant(
                    &mut report,
                    &mut owner,
                    &mut pending,
                    &mut waits,
                    &next,
                    e.ts_ns,
                );
            }
        }
    }
    for (thread, start) in blocked_start {
        blocked_intervals
            .entry(thread)
            .or_default()
            .push((start, trace_end));
    }
    if let Some(active) = owner {
        close_owner(
            &mut report,
            &mut holds,
            active,
            last_ts,
            &runnable,
            window_start,
            window_end,
        );
        report.diagnostics.push(Diagnostic {
            code: "incomplete_hold".into(),
            timestamp_ns: last_ts,
            thread: None,
            detail: "trace ended while ownership was held; closed at final sample".into(),
        });
    }
    for (thread, summary) in &mut report.threads {
        let wait_intervals = waits.get(thread).cloned().unwrap_or_default();
        let hold_intervals = holds.get(thread).cloned().unwrap_or_default();
        summary.wait_p50_ns = percentile(&durations(&wait_intervals), 50);
        summary.wait_p95_ns = percentile(&durations(&wait_intervals), 95);
        summary.ownership_p50_ns = percentile(&durations(&hold_intervals), 50);
        summary.ownership_p95_ns = percentile(&durations(&hold_intervals), 95);
        let window_duration = u128::from(
            window_end
                .unwrap_or(trace_end)
                .saturating_sub(window_start.unwrap_or(trace_start)),
        );
        summary.hold_ns = clipped_events(
            &hold_intervals,
            window_start.unwrap_or(trace_start),
            window_end.unwrap_or(trace_end),
        );
        summary.wait_ns = clipped_events(
            &wait_intervals,
            window_start.unwrap_or(trace_start),
            window_end.unwrap_or(trace_end),
        );
        summary.runnable_blocked_ns = clipped_intervals(
            blocked_intervals.get(thread),
            window_start.unwrap_or(trace_start),
            window_end.unwrap_or(trace_end),
        );
        summary.sample_coverage_ppm = coverage_ppm(summary.hold_ns, window_duration);
    }
    let duration = u128::from(
        window_end
            .unwrap_or(trace_end)
            .saturating_sub(window_start.unwrap_or(trace_start)),
    );
    let ownership = report.threads.values().map(|t| t.hold_ns).sum::<u128>();
    let waiting = report.threads.values().map(|t| t.wait_ns).sum::<u128>();
    let runnable_blocked = report
        .threads
        .values()
        .map(|t| t.runnable_blocked_ns)
        .sum::<u128>();
    report.process = ProcessSummary {
        observed_duration_ns: duration,
        ownership_ns: ownership,
        waiting_ns: waiting,
        runnable_blocked_ns: runnable_blocked,
        unknown_ns: duration.saturating_sub(ownership.min(duration)),
        sample_coverage_ppm: coverage_ppm(ownership, duration),
    };
    report.intervals.sort_by(|a, b| {
        b.score_ns_threads
            .cmp(&a.score_ns_threads)
            .then(a.start_ns.cmp(&b.start_ns))
            .then(a.thread.cmp(&b.thread))
    });
    report.intervals.truncate(20);
    report
}

fn coverage_ppm(covered_ns: u128, duration_ns: u128) -> u32 {
    if duration_ns == 0 {
        return 1_000_000;
    }
    u32::try_from(covered_ns.min(duration_ns).saturating_mul(1_000_000) / duration_ns)
        .unwrap_or(1_000_000)
}

fn clipped_events(intervals: &[(u64, u64)], start: u64, end: u64) -> u128 {
    intervals
        .iter()
        .map(|(interval_start, interval_end)| {
            u128::from(
                interval_end
                    .min(&end)
                    .saturating_sub((*interval_start).max(start)),
            )
        })
        .sum::<u128>()
}

fn durations(intervals: &[(u64, u64)]) -> Vec<u128> {
    intervals
        .iter()
        .map(|(start, end)| u128::from(end.saturating_sub(*start)))
        .collect()
}

fn clipped_intervals(intervals: Option<&Vec<(u64, u64)>>, start: u64, end: u64) -> u128 {
    intervals
        .into_iter()
        .flatten()
        .map(|(interval_start, interval_end)| {
            u128::from(
                interval_end
                    .min(&end)
                    .saturating_sub((*interval_start).max(start)),
            )
        })
        .sum()
}

fn percentile(values: &[u128], percentile: usize) -> u128 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[((sorted.len() - 1) * percentile).div_ceil(100)]
}
fn grant(
    report: &mut Report,
    owner: &mut Option<(String, u64)>,
    pending: &mut BTreeMap<String, PendingAcquire>,
    waits: &mut BTreeMap<String, Vec<(u64, u64)>>,
    thread: &str,
    at: u64,
) {
    if let Some(p) = pending.remove(thread) {
        let wait = u128::from(at.saturating_sub(p.at));
        report.threads.entry(thread.to_owned()).or_default().wait_ns += wait;
        waits.entry(thread.to_owned()).or_default().push((p.at, at));
    }
    *owner = Some((thread.to_owned(), at));
}
fn close_owner(
    report: &mut Report,
    holds: &mut BTreeMap<String, Vec<(u64, u64)>>,
    active: (String, u64),
    end: u64,
    runnable: &BTreeSet<String>,
    window_start: Option<u64>,
    window_end: Option<u64>,
) {
    let (thread, start) = active;
    let duration = end.saturating_sub(start);
    let summary = report.threads.entry(thread.clone()).or_default();
    summary.hold_ns += u128::from(duration);
    holds.entry(thread.clone()).or_default().push((start, end));
    let contenders = runnable.iter().filter(|t| **t != thread).count();
    let clipped_start = start.max(window_start.unwrap_or(start));
    let clipped_end = end.min(window_end.unwrap_or(end));
    summary.contention_ns +=
        u128::from(clipped_end.saturating_sub(clipped_start)) * contenders as u128;
    if contenders > 0 && clipped_end > clipped_start {
        report.intervals.push(Interval {
            start_ns: clipped_start,
            end_ns: clipped_end,
            thread: thread.clone(),
            state: "running".into(),
            contending_threads: contenders,
            score_ns_threads: u128::from(clipped_end - clipped_start) * contenders as u128,
        });
    }
    if let Some(next) = runnable.iter().find(|t| **t != thread) {
        report.threads.entry(next.clone()).or_default().handoffs += 1;
    }
}
fn diag(code: &str, e: &Event, detail: &str) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        timestamp_ns: e.ts_ns,
        thread: Some(e.thread.clone()),
        detail: detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ev(t: u64, thread: &str, kind: EventKind) -> Event {
        Event {
            ts_ns: t,
            thread: thread.into(),
            kind,
        }
    }
    #[test]
    fn calculates_wait_ownership_contention_and_window_intervals() {
        let input = vec![
            ev(0, "a", EventKind::ThreadStart),
            ev(1, "a", EventKind::Acquire),
            ev(2, "b", EventKind::ThreadStart),
            ev(3, "b", EventKind::Acquire),
            ev(8, "a", EventKind::Release),
            ev(10, "b", EventKind::Release),
        ];
        let r = analyze_window(&input, Some(4), Some(9));
        assert_eq!(r.threads["a"].hold_ns, 4);
        assert_eq!(r.threads["b"].wait_ns, 4);
        assert_eq!(r.threads["a"].contention_ns, 4);
        assert_eq!(r.threads["b"].handoffs, 1);
        assert_eq!(r.intervals[0].start_ns, 4);
        assert_eq!(r.intervals[0].end_ns, 8);
        assert_eq!(r.threads["b"].wait_p50_ns, 5);
    }
    #[test]
    fn malformed_ownership_and_reordered_input_are_diagnosed() {
        let r = analyze(&[
            ev(2, "x", EventKind::Acquire),
            ev(1, "x", EventKind::Release),
        ]);
        assert!(r.diagnostics.iter().any(|d| d.code == "clock_order"));
        assert!(r.diagnostics.iter().any(|d| d.code == "unmatched_release"));
        assert!(r.diagnostics.iter().any(|d| d.code == "incomplete_hold"));
    }

    #[test]
    fn window_clips_contention_span_and_scheduled_thread_is_runnable() {
        let r = analyze_window(
            &[
                ev(0, "a", EventKind::ThreadStart),
                ev(1, "a", EventKind::Acquire),
                ev(2, "b", EventKind::Scheduled),
                ev(8, "a", EventKind::Release),
            ],
            Some(4),
            Some(6),
        );
        assert_eq!(r.threads["a"].hold_ns, 2);
        assert_eq!(r.threads["a"].contention_ns, 2);
        assert_eq!((r.intervals[0].start_ns, r.intervals[0].end_ns), (4, 6));
    }
}
