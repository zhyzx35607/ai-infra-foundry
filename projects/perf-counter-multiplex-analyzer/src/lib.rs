use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 1_048_576;
pub const MAX_EVENTS: usize = 256;
pub const MAX_COUNTERS: usize = 128;
pub const MAX_SCHEDULES: usize = 32;
pub const MAX_PHASES: usize = 128;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub counters: Vec<Counter>,
    pub events: Vec<Event>,
    pub phases: Vec<Phase>,
    pub schedules: Vec<Schedule>,
    pub sampling: Sampling,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counter { pub name: String, pub group: String, pub capacity: u32 }
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event { pub name: String, pub group: String, pub pinned: bool, pub rate: f64 }
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Phase { pub name: String, pub weight: f64, pub rates: BTreeMap<String, f64> }
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule { pub name: String, pub slots: Vec<Slot> }
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slot { pub events: Vec<String>, pub counters: Vec<String>, pub duty: f64 }
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sampling { pub windows: u64 }

#[derive(Debug, Serialize)]
pub struct Report { pub assumptions: Assumptions, pub schedules: Vec<ScheduleResult> }
#[derive(Debug, Serialize)]
pub struct Assumptions { pub windows: u64, pub phase_weights_normalized: bool, pub sampling_relative_standard_error_model: String }
#[derive(Debug, Serialize)]
pub struct ScheduleResult { pub name: String, pub compatible: bool, pub issues: Vec<String>, pub weighted_absolute_error: f64, pub sampling_uncertainty: f64, pub events: Vec<EventResult> }
#[derive(Debug, Serialize)]
pub struct EventResult { pub name: String, pub estimated_count: f64, pub reference_count: f64, pub relative_error: f64, pub phase_spread: f64, pub sampling_uncertainty: f64 }

pub fn analyze(input: Input) -> Result<Report, String> {
    validate(&input)?;
    let weight_sum: f64 = input.phases.iter().map(|p| p.weight).sum();
    let weights_normalized = (weight_sum - 1.0).abs() > 1e-12;
    let phases: Vec<(&Phase, f64)> = input.phases.iter().map(|p| (p, p.weight / weight_sum)).collect();
    let events: BTreeMap<&str, &Event> = input.events.iter().map(|e| (e.name.as_str(), e)).collect();
    let counters: BTreeMap<&str, &Counter> = input.counters.iter().map(|c| (c.name.as_str(), c)).collect();
    let mut results = Vec::new();
    for schedule in &input.schedules {
        let mut issues = Vec::new();
        let mut assignments = BTreeMap::<&str, f64>::new();
        for (slot_index, slot) in schedule.slots.iter().enumerate() {
            let capacity: u32 = slot.counters.iter().map(|c| counters[c.as_str()].capacity).sum();
            let counter_groups: BTreeSet<&str> = slot.counters.iter().map(|name| counters[name.as_str()].group.as_str()).collect();
            let mut groups = BTreeSet::new();
            for event_name in &slot.events {
                let event = events[event_name.as_str()];
                groups.insert(event.group.as_str());
                assignments.insert(event_name, slot.duty);
            }
            if slot.events.len() > capacity as usize {
                issues.push(format!("slot {slot_index} has {} events but capacity {capacity}", slot.events.len()));
            }
            if groups.len() > 1 { issues.push(format!("slot {slot_index} combines incompatible groups")); }
            if counter_groups.len() > 1 { issues.push(format!("slot {slot_index} combines counters from distinct groups")); }
            if groups.iter().any(|group| !counter_groups.contains(group)) { issues.push(format!("slot {slot_index} uses counters incompatible with its event group")); }
            if slot.events.iter().any(|name| events[name.as_str()].pinned) && slot.duty < 1.0 {
                issues.push(format!("slot {slot_index} multiplexes a pinned event"));
            }
        }
        for event in &input.events {
            if !assignments.contains_key(event.name.as_str()) { issues.push(format!("event {} is not scheduled", event.name)); }
        }
        let mut event_results = Vec::new();
        let mut weighted_error = 0.0;
        let mut uncertainty_sq = 0.0;
        for event in &input.events {
            let duty = assignments.get(event.name.as_str()).copied().unwrap_or(0.0);
            let mut reference = 0.0;
            let mut estimated = 0.0;
            let mut phase_rates = Vec::new();
            for (phase, weight) in &phases {
                let rate = phase.rates.get(&event.name).copied().unwrap_or(event.rate);
                reference += rate * *weight;
                estimated += if duty > 0.0 { rate * *weight / duty } else { 0.0 };
                phase_rates.push(rate);
            }
            let relative_error = if reference > 0.0 { (estimated - reference).abs() / reference } else { 0.0 };
            let mean = phase_rates.iter().sum::<f64>() / phase_rates.len() as f64;
            let spread = if mean > 0.0 { (phase_rates.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / phase_rates.len() as f64).sqrt() / mean } else { 0.0 };
            let sampling = if input.sampling.windows > 0 { relative_error / (input.sampling.windows as f64).sqrt() } else { 0.0 };
            weighted_error += reference * relative_error;
            uncertainty_sq += (reference * sampling).powi(2);
            event_results.push(EventResult { name: event.name.clone(), estimated_count: estimated, reference_count: reference, relative_error, phase_spread: spread, sampling_uncertainty: sampling });
        }
        results.push(ScheduleResult { name: schedule.name.clone(), compatible: issues.is_empty(), issues, weighted_absolute_error: weighted_error, sampling_uncertainty: uncertainty_sq.sqrt(), events: event_results });
    }
    results.sort_by(|a,b| a.name.cmp(&b.name));
    Ok(Report { assumptions: Assumptions { windows: input.sampling.windows, phase_weights_normalized: weights_normalized, sampling_relative_standard_error_model: "relative_error / sqrt(windows)".into() }, schedules: results })
}

fn validate(input: &Input) -> Result<(), String> {
    if input.events.is_empty() || input.counters.is_empty() || input.phases.is_empty() || input.schedules.is_empty() { return Err("events, counters, phases, and schedules must be non-empty".into()); }
    if input.events.len() > MAX_EVENTS || input.counters.len() > MAX_COUNTERS || input.schedules.len() > MAX_SCHEDULES || input.phases.len() > MAX_PHASES { return Err("input exceeds collection limits".into()); }
    if input.sampling.windows == 0 { return Err("sampling.windows must be positive".into()); }
    let mut names = BTreeSet::new();
    for counter in &input.counters { if counter.name.is_empty() || counter.group.is_empty() || counter.capacity == 0 || !names.insert(counter.name.as_str()) { return Err("counter names and groups must be non-empty and capacity positive".into()); } }
    names.clear();
    for event in &input.events { if event.name.is_empty() || event.group.is_empty() || !event.rate.is_finite() || event.rate < 0.0 || !names.insert(event.name.as_str()) { return Err("event names must be unique and rates finite/non-negative".into()); } }
    let event_names: BTreeSet<&str> = input.events.iter().map(|e| e.name.as_str()).collect();
    let counter_names: BTreeSet<&str> = input.counters.iter().map(|c| c.name.as_str()).collect();
    let mut total_weight = 0.0;
    for phase in &input.phases {
        if phase.name.is_empty() || !phase.weight.is_finite() || phase.weight <= 0.0 { return Err("phase weights must be finite and positive".into()); }
        total_weight += phase.weight;
        if phase.rates.iter().any(|(name, rate)| !event_names.contains(name.as_str()) || !rate.is_finite() || *rate < 0.0) { return Err("phase rates must reference events and be finite/non-negative".into()); }
    }
    if !total_weight.is_finite() { return Err("phase weight sum is not finite".into()); }
    for schedule in &input.schedules {
        if schedule.name.is_empty() || schedule.slots.is_empty() { return Err("schedule names and slots must be non-empty".into()); }
        let mut scheduled = BTreeSet::new();
        for slot in &schedule.slots {
            if slot.events.is_empty() || slot.counters.is_empty() || !slot.duty.is_finite() || slot.duty <= 0.0 || slot.duty > 1.0 { return Err("slots require events, counters, and duty in (0,1]".into()); }
            if slot.events.iter().any(|e| !event_names.contains(e.as_str()) || !scheduled.insert(e.as_str())) || slot.counters.iter().any(|c| !counter_names.contains(c.as_str())) { return Err("unknown or repeated schedule event/counter".into()); }
        }
    }
    Ok(())
}

pub fn parse_json(bytes: &[u8]) -> Result<Input, String> {
    if bytes.len() > MAX_INPUT_BYTES { return Err(format!("input exceeds {MAX_INPUT_BYTES} bytes")); }
    serde_json::from_slice(bytes).map_err(|e| format!("invalid input JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flags_capacity_groups_and_pinned_and_attributes_error() {
        let input: Input = serde_json::from_str(r#"{"counters":[{"name":"c0","group":"g1","capacity":1}],"events":[{"name":"a","group":"g1","pinned":true,"rate":10.0},{"name":"b","group":"g2","pinned":false,"rate":20.0}],"phases":[{"name":"p","weight":1.0,"rates":{"a":10.0,"b":20.0}}],"schedules":[{"name":"bad","slots":[{"events":["a","b"],"counters":["c0"],"duty":0.5}]}],"sampling":{"windows":4}}"#).unwrap();
        let report = analyze(input).unwrap();
        assert!(!report.schedules[0].compatible);
        assert!(report.schedules[0].issues.len() >= 2);
        assert_eq!(report.schedules[0].events[0].relative_error, 1.0);
    }
}
