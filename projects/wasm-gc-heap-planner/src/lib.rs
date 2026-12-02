use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TraceEvent {
    Allocate { id: String, size_bytes: u64 },
    Retain { id: String },
    Release { id: String },
    Phase { name: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    /// Collection is triggered when allocated bytes since the last collection
    /// reach this threshold, or when projected heap occupancy exceeds the cap.
    pub allocation_threshold_bytes: u64,
    pub heap_limit_bytes: u64,
    /// Estimated pause time per reclaimed MiB.
    #[serde(default = "default_pause_per_mib")]
    pub pause_ms_per_mib: f64,
}
fn default_pause_per_mib() -> f64 { 1.0 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseMetrics {
    pub name: String,
    pub duration_ms: u64,
    pub allocated_bytes: u64,
    pub allocation_rate_bytes_per_ms: f64,
    pub peak_live_bytes: u64,
    pub collections: u64,
    pub reclaimed_bytes: u64,
    pub estimated_pause_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaySummary {
    pub valid: bool,
    pub errors: Vec<String>,
    pub allocated_bytes: u64,
    pub peak_live_bytes: u64,
    pub collections: u64,
    pub reclaimed_bytes: u64,
    pub estimated_pause_ms: f64,
    pub phases: Vec<PhaseMetrics>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SweepResult {
    pub policy: Policy,
    pub summary: ReplaySummary,
}

#[derive(Default)]
struct PhaseAccum {
    name: String,
    allocated: u64,
    peak: u64,
    collections: u64,
    reclaimed: u64,
    pause_ms: f64,
}

fn invalid(errors: Vec<String>) -> ReplaySummary {
    ReplaySummary { valid: false, errors, allocated_bytes: 0, peak_live_bytes: 0, collections: 0, reclaimed_bytes: 0, estimated_pause_ms: 0.0, phases: vec![] }
}

pub fn validate_policy(policy: &Policy) -> Vec<String> {
    let mut errors = Vec::new();
    if policy.allocation_threshold_bytes == 0 { errors.push("allocation_threshold_bytes must be positive".into()); }
    if policy.heap_limit_bytes == 0 { errors.push("heap_limit_bytes must be positive".into()); }
    if !policy.pause_ms_per_mib.is_finite() || policy.pause_ms_per_mib < 0.0 { errors.push("pause_ms_per_mib must be finite and non-negative".into()); }
    errors
}

pub fn replay(events: &[TraceEvent], policy: &Policy) -> ReplaySummary {
    let mut errors = validate_policy(policy);
    if events.is_empty() { errors.push("trace must contain at least one event".into()); }
    let mut allocated_ids = BTreeSet::new();
    let mut live: BTreeMap<String, u64> = BTreeMap::new();
    let mut phases = vec![PhaseAccum { name: "default".into(), ..PhaseAccum::default() }];
    let mut allocated_total = 0u64;
    let mut live_bytes = 0u64;
    let mut peak_live = 0u64;
    let mut since_collection = 0u64;
    let mut collections = 0u64;
    let mut reclaimed_total = 0u64;
    let mut pause_total = 0.0;

    for (index, event) in events.iter().enumerate() {
        match event {
            TraceEvent::Phase { name } => {
                if name.trim().is_empty() { errors.push(format!("event {index}: phase name must not be empty")); }
                else if phases.last().map(|p| p.name.as_str()) != Some(name.as_str()) {
                    phases.push(PhaseAccum { name: name.clone(), ..PhaseAccum::default() });
                }
            }
            TraceEvent::Allocate { id, size_bytes } => {
                if id.trim().is_empty() { errors.push(format!("event {index}: object id must not be empty")); continue; }
                if *size_bytes == 0 { errors.push(format!("event {index}: object size must be positive")); continue; }
                if !allocated_ids.insert(id.clone()) { errors.push(format!("event {index}: object id allocated more than once: {id}")); continue; }
                live.insert(id.clone(), *size_bytes);
                live_bytes = live_bytes.saturating_add(*size_bytes);
                allocated_total = allocated_total.saturating_add(*size_bytes);
                since_collection = since_collection.saturating_add(*size_bytes);
                let phase = phases.last_mut().expect("initial phase exists");
                phase.allocated = phase.allocated.saturating_add(*size_bytes);
                peak_live = peak_live.max(live_bytes);
                phase.peak = phase.peak.max(live_bytes);
                if since_collection >= policy.allocation_threshold_bytes || live_bytes > policy.heap_limit_bytes {
                    let reclaimed = live_bytes;
                    live.clear();
                    live_bytes = 0;
                    since_collection = 0;
                    collections = collections.saturating_add(1);
                    reclaimed_total = reclaimed_total.saturating_add(reclaimed);
                    let pause = reclaimed as f64 / (1024.0 * 1024.0) * policy.pause_ms_per_mib;
                    pause_total += pause;
                    let phase = phases.last_mut().expect("initial phase exists");
                    phase.collections = phase.collections.saturating_add(1);
                    phase.reclaimed = phase.reclaimed.saturating_add(reclaimed);
                    phase.pause_ms += pause;
                }
            }
            TraceEvent::Retain { id } => {
                if !live.contains_key(id) { errors.push(format!("event {index}: cannot retain non-live object: {id}")); }
            }
            TraceEvent::Release { id } => match live.remove(id) {
                Some(size) => live_bytes = live_bytes.saturating_sub(size),
                None => errors.push(format!("event {index}: cannot release non-live object: {id}")),
            },
        }
    }
    if !errors.is_empty() { return invalid(errors); }
    let phases = phases.into_iter().map(|p| PhaseMetrics {
        name: p.name,
        duration_ms: 0,
        allocated_bytes: p.allocated,
        allocation_rate_bytes_per_ms: 0.0,
        peak_live_bytes: p.peak,
        collections: p.collections,
        reclaimed_bytes: p.reclaimed,
        estimated_pause_ms: p.pause_ms,
    }).collect();
    ReplaySummary { valid: true, errors: vec![], allocated_bytes: allocated_total, peak_live_bytes: peak_live, collections, reclaimed_bytes: reclaimed_total, estimated_pause_ms: pause_total, phases }
}

pub fn policy_sweep(events: &[TraceEvent], thresholds: &[u64], heap_limits: &[u64], pause_ms_per_mib: f64) -> Vec<SweepResult> {
    let mut results = Vec::new();
    for &threshold in thresholds {
        for &heap_limit in heap_limits {
            let policy = Policy { allocation_threshold_bytes: threshold, heap_limit_bytes: heap_limit, pause_ms_per_mib };
            let summary = replay(events, &policy);
            results.push(SweepResult { policy, summary });
        }
    }
    results
}

/// Assign phase durations by name after replay. Rates are computed from phase allocations.
pub fn apply_phase_durations(summary: &mut ReplaySummary, durations_ms: &BTreeMap<String, u64>) {
    for phase in &mut summary.phases {
        phase.duration_ms = durations_ms.get(&phase.name).copied().unwrap_or(0);
        phase.allocation_rate_bytes_per_ms = if phase.duration_ms == 0 { 0.0 } else { phase.allocated_bytes as f64 / phase.duration_ms as f64 };
    }
}
