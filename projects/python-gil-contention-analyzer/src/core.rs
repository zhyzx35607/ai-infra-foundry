use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Normalized event consumed by the interval reconstructor.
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
    pub contending_threads: usize,
    pub score_ns_threads: u128,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct ThreadSummary {
    pub wait_ns: u128,
    pub hold_ns: u128,
    pub handoffs: u64,
    pub contention_ns: u128,
    pub acquire_count: u64,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Report {
    pub threads: BTreeMap<String, ThreadSummary>,
    pub intervals: Vec<Interval>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Copy)]
struct PendingAcquire { at: u64 }

/// Reconstruct best-effort GIL ownership from normalized events. Equal-time
/// events preserve input order; out-of-order events are sorted and diagnosed.
#[must_use]
pub fn analyze(events: &[Event]) -> Report {
    let mut report = Report::default();
    let mut ordered: Vec<(usize, &Event)> = events.iter().enumerate().collect();
    if events.windows(2).any(|w| w[1].ts_ns < w[0].ts_ns) {
        report.diagnostics.push(Diagnostic { code: "clock_order".into(), timestamp_ns: 0, thread: None,
            detail: "events were not timestamp ordered; stable sort applied".into() });
    }
    ordered.sort_by_key(|(i, e)| (e.ts_ns, *i));
    let mut owner: Option<(String, u64)> = None;
    let mut pending: BTreeMap<String, PendingAcquire> = BTreeMap::new();
    let mut runnable: BTreeSet<String> = BTreeSet::new();
    let mut last_ts = 0;
    for (_, e) in ordered {
        last_ts = last_ts.max(e.ts_ns);
        report.threads.entry(e.thread.clone()).or_default();
        match e.kind {
            EventKind::ThreadStart | EventKind::Runnable => { runnable.insert(e.thread.clone()); }
            EventKind::ThreadEnd => {
                runnable.remove(&e.thread);
                pending.remove(&e.thread);
                if owner.as_ref().is_some_and(|(t, _)| t == &e.thread) {
                    if let Some(active) = owner.take() { close_owner(&mut report, active, e.ts_ns, &runnable); }
                }
            }
            EventKind::Blocked => { runnable.remove(&e.thread); }
            EventKind::Acquire => {
                runnable.insert(e.thread.clone());
                if pending.insert(e.thread.clone(), PendingAcquire { at: e.ts_ns }).is_some() {
                    report.diagnostics.push(diag("duplicate_acquire", e, "replaced unmatched acquire"));
                }
                if let Some(summary) = report.threads.get_mut(&e.thread) { summary.acquire_count += 1; }
                if owner.is_none() {
                    grant(&mut report, &mut owner, &mut pending, &e.thread, e.ts_ns);
                }
            }
            EventKind::Release => {
                if owner.as_ref().is_some_and(|(t, _)| t == &e.thread) {
                    if let Some(active) = owner.take() { close_owner(&mut report, active, e.ts_ns, &runnable); }
                } else {
                    report.diagnostics.push(diag("unmatched_release", e, "release by non-owner"));
                    pending.remove(&e.thread);
                }
            }
        }
        // A waiting thread receives the lock at the release timestamp.
        if owner.is_none() {
            if let Some(next) = pending.iter().min_by_key(|(name, p)| (p.at, *name)).map(|(n, _)| n.clone()) {
                grant(&mut report, &mut owner, &mut pending, &next, e.ts_ns);
            }
        }
    }
    if let Some((thread, start)) = owner {
        close_owner(&mut report, (thread, start), last_ts, &runnable);
        report.diagnostics.push(Diagnostic { code: "incomplete_hold".into(), timestamp_ns: last_ts, thread: None,
            detail: "trace ended while a thread owned the GIL; hold closed at final event".into() });
    }
    report.intervals.sort_by(|a,b| b.score_ns_threads.cmp(&a.score_ns_threads).then(a.start_ns.cmp(&b.start_ns)).then(a.thread.cmp(&b.thread)));
    report
}

fn grant(report: &mut Report, owner: &mut Option<(String,u64)>, pending: &mut BTreeMap<String,PendingAcquire>, thread: &str, at: u64) {
    if let Some(p) = pending.remove(thread) {
        let s = report.threads.entry(thread.to_owned()).or_default();
        s.wait_ns += u128::from(at.saturating_sub(p.at));
    }
    *owner = Some((thread.to_owned(), at));
}

fn close_owner(report: &mut Report, active: (String,u64), end: u64, runnable: &BTreeSet<String>) {
    let (thread, start) = active;
    let duration = end.saturating_sub(start);
    let contenders = runnable.iter().filter(|t| **t != thread).count();
    let summary = report.threads.entry(thread.clone()).or_default();
    summary.hold_ns += u128::from(duration);
    summary.contention_ns += u128::from(duration) * contenders as u128;
    if contenders > 0 {
        report.intervals.push(Interval { start_ns: start, end_ns: end, thread: thread.clone(), contending_threads: contenders,
            score_ns_threads: u128::from(duration) * contenders as u128 });
    }
    if let Some(next) = runnable.iter().find(|t| **t != thread) {
        report.threads.entry(next.clone()).or_default().handoffs += 1;
    }
}

fn diag(code: &str, e: &Event, detail: &str) -> Diagnostic {
    Diagnostic { code: code.into(), timestamp_ns: e.ts_ns, thread: Some(e.thread.clone()), detail: detail.into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ev(t:u64, thread:&str, kind:EventKind)->Event { Event {ts_ns:t, thread:thread.into(),kind} }
    #[test]
    fn attributes_wait_hold_and_runnable_contention_deterministically() {
        let input=vec![ev(0,"a",EventKind::ThreadStart),ev(1,"a",EventKind::Acquire),ev(2,"b",EventKind::ThreadStart),ev(3,"b",EventKind::Acquire),ev(8,"a",EventKind::Release),ev(10,"b",EventKind::Release)];
        let r=analyze(&input);
        assert_eq!(r.threads["a"].hold_ns,7);
        assert_eq!(r.threads["b"].wait_ns,5);
        assert_eq!(r.threads["a"].contention_ns,7);
        assert_eq!(r.threads["b"].handoffs,1);
        assert_eq!(r.intervals[0].score_ns_threads,7);
    }
    #[test]
    fn incomplete_and_malformed_ownership_are_diagnosed() {
        let r=analyze(&[ev(2,"x",EventKind::Acquire),ev(1,"x",EventKind::Release)]);
        assert!(r.diagnostics.iter().any(|d| d.code=="clock_order"));
        assert!(r.diagnostics.iter().any(|d| d.code=="unmatched_release"));
        assert!(r.diagnostics.iter().any(|d| d.code=="incomplete_hold"));
    }
}
