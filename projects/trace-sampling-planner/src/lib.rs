use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Span {
    pub trace_id: String,
    pub service: String,
    pub operation: String,
    pub duration_ms: u64,
    #[serde(default)]
    pub error: bool,
    #[serde(default = "default_size")]
    pub bytes: usize,
}
fn default_size() -> usize {
    1
}

#[derive(Clone, Debug, Serialize)]
pub struct TraceSummary {
    pub trace_id: String,
    pub span_count: u64,
    pub bytes: usize,
    pub max_duration_ms: u64,
    pub error: bool,
    pub services: BTreeSet<String>,
    pub operations: BTreeSet<String>,
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_traces: usize,
    pub max_bytes: usize,
    pub max_spans_per_trace: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_traces: 10_000,
            max_bytes: 64 * 1024 * 1024,
            max_spans_per_trace: 100_000,
        }
    }
}

#[derive(Default)]
pub struct Aggregator {
    limits: Limits,
    traces: BTreeMap<String, TraceSummary>,
    bytes: usize,
    pub rejected_spans: u64,
}
impl Aggregator {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }
    pub fn push(&mut self, span: Span) -> bool {
        if span.bytes > self.limits.max_bytes {
            self.rejected_spans += 1;
            return false;
        }
        if !self.traces.contains_key(&span.trace_id) && self.traces.len() >= self.limits.max_traces
        {
            self.rejected_spans += 1;
            return false;
        }
        let current = self.traces.get(&span.trace_id);
        if current.is_some_and(|t| t.span_count >= self.limits.max_spans_per_trace)
            || self.bytes.saturating_add(span.bytes) > self.limits.max_bytes
        {
            self.rejected_spans += 1;
            return false;
        }
        self.bytes += span.bytes;
        let summary = self
            .traces
            .entry(span.trace_id.clone())
            .or_insert_with(|| TraceSummary {
                trace_id: span.trace_id,
                span_count: 0,
                bytes: 0,
                max_duration_ms: 0,
                error: false,
                services: BTreeSet::new(),
                operations: BTreeSet::new(),
            });
        summary.span_count += 1;
        summary.bytes += span.bytes;
        summary.max_duration_ms = summary.max_duration_ms.max(span.duration_ms);
        summary.error |= span.error;
        summary.services.insert(span.service);
        summary.operations.insert(span.operation);
        true
    }
    pub fn finish(self) -> Vec<TraceSummary> {
        self.traces.into_values().collect()
    }
    pub fn memory_bytes(&self) -> usize {
        self.bytes
    }
    pub fn trace_count(&self) -> usize {
        self.traces.len()
    }
}

#[derive(Clone, Debug)]
pub struct Policy {
    pub budget_bytes: usize,
    pub error_priority: u32,
    pub latency_threshold_ms: u64,
    pub latency_priority: u32,
    pub rarity_priority: u32,
    pub coverage_priority: u32,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            budget_bytes: 1024 * 1024,
            error_priority: 100,
            latency_threshold_ms: 1000,
            latency_priority: 80,
            rarity_priority: 60,
            coverage_priority: 20,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub trace_id: String,
    pub keep: bool,
    pub bytes: usize,
    pub priority: u64,
    pub reasons: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub budget_bytes: usize,
    pub used_bytes: usize,
    pub total_bytes: usize,
    pub kept_traces: usize,
    pub total_traces: usize,
    pub error_coverage: usize,
    pub latency_coverage: usize,
    pub service_coverage: usize,
    pub decisions: Vec<Decision>,
}

pub fn plan(traces: &[TraceSummary], policy: &Policy) -> Report {
    let mut services: HashMap<&str, usize> = HashMap::new();
    let mut operations: HashMap<&str, usize> = HashMap::new();
    for trace in traces {
        for s in &trace.services {
            *services.entry(s).or_default() += 1;
        }
        for o in &trace.operations {
            *operations.entry(o).or_default() += 1;
        }
    }
    let mut ranked: Vec<(usize, u64, Vec<String>)> = traces
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let mut reasons = Vec::new();
            let mut score = 0u64;
            if t.error {
                score += policy.error_priority as u64;
                reasons.push("error".into());
            }
            if t.max_duration_ms >= policy.latency_threshold_ms {
                score += policy.latency_priority as u64;
                reasons.push("latency_outlier".into());
            }
            if t.services
                .iter()
                .any(|s| services.get(s.as_str()) == Some(&1))
                || t.operations
                    .iter()
                    .any(|o| operations.get(o.as_str()) == Some(&1))
            {
                score += policy.rarity_priority as u64;
                reasons.push("rare_service_or_operation".into());
            }
            if !t.services.is_empty() {
                score += policy.coverage_priority as u64;
                reasons.push("service_coverage".into());
            }
            (i, score, reasons)
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| traces[a.0].trace_id.cmp(&traces[b.0].trace_id))
    });
    let mut used = 0usize;
    let mut chosen = BTreeSet::new();
    let mut covered_services = BTreeSet::new();
    for (i, _, _) in &ranked {
        let trace = &traces[*i];
        let adds_service = trace
            .services
            .iter()
            .any(|service| !covered_services.contains(service));
        if adds_service && used.saturating_add(trace.bytes) <= policy.budget_bytes {
            used += trace.bytes;
            chosen.insert(*i);
            covered_services.extend(trace.services.iter().cloned());
        }
    }
    for (i, _, _) in &ranked {
        if chosen.contains(i) {
            continue;
        }
        let cost = traces[*i].bytes;
        if used.saturating_add(cost) <= policy.budget_bytes {
            used += cost;
            chosen.insert(*i);
        }
    }
    let decisions: Vec<Decision> = traces
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let (_, priority, mut reasons) = ranked.iter().find(|x| x.0 == i).unwrap().clone();
            let keep = chosen.contains(&i);
            if keep {
                if t.services.iter().any(|service| {
                    !traces.iter().enumerate().any(|(other_i, other)| {
                        other_i != i
                            && chosen.contains(&other_i)
                            && other.services.contains(service)
                    })
                }) {
                    reasons.push("coverage_allocation".into());
                }
                reasons.push("within_budget".into());
            } else {
                reasons.push("budget_exceeded".into());
            }
            Decision {
                trace_id: t.trace_id.clone(),
                keep,
                bytes: t.bytes,
                priority,
                reasons,
            }
        })
        .collect();
    let kept: Vec<&TraceSummary> = traces
        .iter()
        .enumerate()
        .filter(|(i, _)| chosen.contains(i))
        .map(|(_, t)| t)
        .collect();
    Report {
        budget_bytes: policy.budget_bytes,
        used_bytes: used,
        total_bytes: traces.iter().map(|t| t.bytes).sum(),
        kept_traces: kept.len(),
        total_traces: traces.len(),
        error_coverage: kept.iter().filter(|t| t.error).count(),
        latency_coverage: kept
            .iter()
            .filter(|t| t.max_duration_ms >= policy.latency_threshold_ms)
            .count(),
        service_coverage: kept
            .iter()
            .flat_map(|t| t.services.iter())
            .collect::<BTreeSet<_>>()
            .len(),
        decisions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span(id: &str, service: &str, duration: u64, error: bool) -> Span {
        Span {
            trace_id: id.into(),
            service: service.into(),
            operation: "op".into(),
            duration_ms: duration,
            error,
            bytes: 10,
        }
    }
    #[test]
    fn bounds_and_replay_are_deterministic() {
        let mut a = Aggregator::new(Limits {
            max_traces: 4,
            max_bytes: 100,
            max_spans_per_trace: 3,
        });
        a.push(span("routine", "web", 5, false));
        a.push(span("rare", "rare", 9, true));
        a.push(span("slow", "web", 500, false));
        assert_eq!(a.memory_bytes(), 30);
        let summaries = a.finish();
        let policy = Policy {
            budget_bytes: 20,
            latency_threshold_ms: 100,
            ..Policy::default()
        };
        let first = serde_json::to_string(&plan(&summaries, &policy)).unwrap();
        let second = serde_json::to_string(&plan(&summaries, &policy)).unwrap();
        assert_eq!(first, second);
        let report = plan(&summaries, &policy);
        assert!(report.used_bytes <= 20);
        assert_eq!(report.error_coverage, 1);
        assert_eq!(report.latency_coverage, 1);
    }
    #[test]
    fn rejects_over_capacity_without_growing_state() {
        let mut a = Aggregator::new(Limits {
            max_traces: 1,
            max_bytes: 5,
            max_spans_per_trace: 1,
        });
        assert!(!a.push(span("large", "x", 1, false)));
        assert_eq!(a.trace_count(), 0);
        assert_eq!(a.memory_bytes(), 0);
        assert!(a.push(Span {
            bytes: 5,
            ..span("ok", "x", 1, false)
        }));
        assert!(!a.push(span("second", "x", 1, false)));
        assert_eq!(a.trace_count(), 1);
        assert_eq!(a.memory_bytes(), 5);
    }

    #[test]
    fn reserves_budget_for_distinct_service_coverage() {
        let mut a = Aggregator::new(Limits::default());
        a.push(span("error-a", "service-a", 1, true));
        a.push(span("error-a-copy", "service-a", 1, true));
        a.push(span("service-b", "service-b", 1, false));
        let summaries = a.finish();
        let report = plan(
            &summaries,
            &Policy {
                budget_bytes: 20,
                ..Policy::default()
            },
        );
        assert_eq!(report.service_coverage, 2);
        assert!(report
            .decisions
            .iter()
            .any(|decision| { decision.trace_id == "service-b" && decision.keep }));
    }
}
