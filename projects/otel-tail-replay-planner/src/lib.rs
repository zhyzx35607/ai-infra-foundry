//! Deterministic bounded-memory replay of spans through tail-sampling policies.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    pub trace_id: String,
    pub span_id: String,
    pub at_ns: u64,
    pub duration_ns: u64,
    #[serde(default)]
    pub error: bool,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub exemplars: Vec<String>,
    #[serde(default = "default_bytes")]
    pub bytes: usize,
}
fn default_bytes() -> usize {
    128
}

#[derive(Clone, Debug)]
pub enum Rule {
    Error,
    MinLatency(u64),
    Attribute { key: String, value: String },
}
#[derive(Clone, Debug)]
pub struct Policy {
    pub name: String,
    pub rules: Vec<Rule>,
    pub require_all: bool,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            name: "default".into(),
            rules: vec![Rule::Error, Rule::MinLatency(500_000_000)],
            require_all: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub capacity_bytes: usize,
    pub decision_window_ns: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            capacity_bytes: 1_048_576,
            decision_window_ns: 5_000_000_000,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub policy: String,
    pub input_spans: usize,
    pub input_exemplars: usize,
    pub sampled_traces: usize,
    pub dropped_traces: usize,
    pub complete_traces: usize,
    pub incomplete_traces: usize,
    pub orphaned_exemplars: usize,
    pub lost_links: usize,
    pub peak_buffer_bytes: usize,
    pub evicted_traces: usize,
    pub window_expired_traces: usize,
    pub decision_delay_ns_total: u128,
    pub decisions: BTreeMap<String, usize>,
    pub eviction_causes: BTreeMap<String, usize>,
    pub sampled_latency_ns_total: u128,
    pub sampled_latency_ns_max: u64,
    pub memory_bytes_processed: u128,
    pub yield_percent: f64,
}

#[derive(Clone, Debug)]
pub struct Sweep {
    pub capacities_bytes: Vec<usize>,
    pub decision_windows_ns: Vec<u64>,
    pub latency_thresholds_ns: Vec<u64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct SweepReport {
    pub reports: Vec<Report>,
}

#[derive(Default)]
struct Trace {
    spans: Vec<Span>,
    bytes: usize,
    first: u64,
    deadline: u64,
}
fn reason(trace: &Trace, policy: &Policy) -> Option<String> {
    let matches: Vec<(&str, bool)> = policy
        .rules
        .iter()
        .map(|rule| match rule {
            Rule::Error => ("error", trace.spans.iter().any(|s| s.error)),
            Rule::MinLatency(n) => (
                "latency",
                trace.spans.iter().map(|s| s.duration_ns).max().unwrap_or(0) >= *n,
            ),
            Rule::Attribute { key, value } => (
                "attribute",
                trace
                    .spans
                    .iter()
                    .any(|s| s.attributes.get(key) == Some(value)),
            ),
        })
        .collect();
    let hit = if policy.require_all {
        !matches.is_empty() && matches.iter().all(|(_, hit)| *hit)
    } else {
        matches.iter().any(|(_, hit)| *hit)
    };
    if !hit {
        return None;
    }
    matches
        .into_iter()
        .find(|(_, hit)| *hit)
        .map(|(name, _)| name.to_string())
}
pub fn parse_jsonl<R: BufRead>(reader: R) -> Result<Vec<Span>, String> {
    let mut out = Vec::new();
    for (i, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let span: Span = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", i + 1))?;
        if span.trace_id.is_empty() || span.span_id.is_empty() {
            return Err(format!(
                "line {}: trace_id and span_id must be nonempty",
                i + 1
            ));
        }
        out.push(span);
    }
    Ok(out)
}

pub fn replay(spans: &[Span], policy: &Policy, config: &Config) -> Report {
    let mut report = Report {
        policy: policy.name.clone(),
        input_spans: spans.len(),
        input_exemplars: spans.iter().map(|s| s.exemplars.len()).sum(),
        sampled_traces: 0,
        dropped_traces: 0,
        complete_traces: 0,
        incomplete_traces: 0,
        orphaned_exemplars: 0,
        lost_links: 0,
        peak_buffer_bytes: 0,
        evicted_traces: 0,
        window_expired_traces: 0,
        decision_delay_ns_total: 0,
        decisions: BTreeMap::new(),
        eviction_causes: BTreeMap::new(),
        sampled_latency_ns_total: 0,
        sampled_latency_ns_max: 0,
        memory_bytes_processed: spans.iter().map(|s| s.bytes as u128).sum(),
        yield_percent: 0.0,
    };
    let mut ordered = spans.to_vec();
    ordered.sort_by(|a, b| {
        a.at_ns
            .cmp(&b.at_ns)
            .then(a.trace_id.cmp(&b.trace_id))
            .then(a.span_id.cmp(&b.span_id))
    });
    let mut active: BTreeMap<String, Trace> = BTreeMap::new();
    let mut sampled_ids = BTreeSet::new();
    let mut used = 0usize;
    for span in ordered {
        let now = span.at_ns;
        let expired: Vec<String> = active
            .iter()
            .filter(|(_, t)| now >= t.deadline)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(t) = active.remove(&id) {
                used = used.saturating_sub(t.bytes);
                finalize(t, policy, &mut report, &mut sampled_ids, "window_expired");
                report.window_expired_traces += 1;
            }
        }
        let id = span.trace_id.clone();
        let tr = active.entry(id).or_insert_with(|| Trace {
            first: now,
            deadline: now.saturating_add(config.decision_window_ns),
            ..Trace::default()
        });
        tr.bytes = tr.bytes.saturating_add(span.bytes);
        used = used.saturating_add(span.bytes);
        tr.spans.push(span);
        report.peak_buffer_bytes = report.peak_buffer_bytes.max(used);
        while used > config.capacity_bytes {
            let victim = active
                .iter()
                .min_by(|a, b| a.1.first.cmp(&b.1.first).then(a.0.cmp(b.0)))
                .map(|(id, _)| id.clone());
            if let Some(v) = victim {
                if let Some(t) = active.remove(&v) {
                    used = used.saturating_sub(t.bytes);
                    finalize(
                        t,
                        policy,
                        &mut report,
                        &mut sampled_ids,
                        "capacity_eviction",
                    );
                    report.evicted_traces += 1;
                }
            } else {
                break;
            }
        }
    }
    for (_, t) in active {
        finalize(t, policy, &mut report, &mut sampled_ids, "end_of_stream");
    }
    report.orphaned_exemplars = spans
        .iter()
        .filter(|s| !sampled_ids.contains(&s.trace_id))
        .map(|s| s.exemplars.len())
        .sum();
    let spans_by_trace: BTreeMap<&str, BTreeSet<&str>> =
        spans.iter().fold(BTreeMap::new(), |mut m, s| {
            m.entry(&s.trace_id).or_default().insert(&s.span_id);
            m
        });
    report.lost_links = spans
        .iter()
        .filter(|s| sampled_ids.contains(&s.trace_id))
        .flat_map(|s| {
            s.links
                .iter()
                .map(move |link| (s.trace_id.as_str(), link.as_str()))
        })
        .filter(|(id, link)| !spans_by_trace.get(id).is_some_and(|ids| ids.contains(link)))
        .count();
    report.yield_percent = if spans.is_empty() {
        0.0
    } else {
        report.sampled_traces as f64 * 100.0
            / spans
                .iter()
                .map(|s| &s.trace_id)
                .collect::<BTreeSet<_>>()
                .len() as f64
    };
    report
}
fn finalize(
    t: Trace,
    policy: &Policy,
    report: &mut Report,
    retained: &mut BTreeSet<String>,
    cause: &str,
) {
    let picked = reason(&t, policy);
    let keep = picked.is_some();
    if keep {
        report.sampled_traces += 1;
        retained.insert(t.spans[0].trace_id.clone());
        *report.decisions.entry(picked.unwrap()).or_default() += 1;
    } else {
        report.dropped_traces += 1;
        *report.decisions.entry("no_match".into()).or_default() += 1;
    }
    if t.spans.len() > 1 {
        report.complete_traces += 1;
    } else {
        report.incomplete_traces += 1;
    }
    *report.eviction_causes.entry(cause.into()).or_default() += 1;
    let last = t.spans.iter().map(|s| s.at_ns).max().unwrap_or(t.first);
    report.decision_delay_ns_total += u128::from(last.saturating_sub(t.first));
    if keep {
        let latency = t.spans.iter().map(|s| s.duration_ns).max().unwrap_or(0);
        report.sampled_latency_ns_total += u128::from(latency);
        report.sampled_latency_ns_max = report.sampled_latency_ns_max.max(latency);
    }
}

pub fn sweep(spans: &[Span], policy: &Policy, settings: &Sweep) -> SweepReport {
    let capacities = if settings.capacities_bytes.is_empty() {
        vec![Config::default().capacity_bytes]
    } else {
        settings.capacities_bytes.clone()
    };
    let windows = if settings.decision_windows_ns.is_empty() {
        vec![Config::default().decision_window_ns]
    } else {
        settings.decision_windows_ns.clone()
    };
    let thresholds = if settings.latency_thresholds_ns.is_empty() {
        vec![500_000_000]
    } else {
        settings.latency_thresholds_ns.clone()
    };
    let mut reports = Vec::new();
    for capacity in capacities {
        for window in &windows {
            for threshold in &thresholds {
                let mut candidate = policy.clone();
                candidate.name = format!(
                    "{}@capacity={capacity},window={window},latency={threshold}",
                    policy.name
                );
                for rule in &mut candidate.rules {
                    if matches!(rule, Rule::MinLatency(_)) {
                        *rule = Rule::MinLatency(*threshold);
                    }
                }
                reports.push(replay(
                    spans,
                    &candidate,
                    &Config {
                        capacity_bytes: capacity,
                        decision_window_ns: *window,
                    },
                ));
            }
        }
    }
    SweepReport { reports }
}
