use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;

pub const MAX_TRACE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_EVENTS: usize = 1_000_000;
pub const MAX_ALLOCATION_BYTES: u64 = 1 << 40;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Allocate { id: u64, size: u64, #[serde(default)] stream: Option<String> },
    Free { id: u64, #[serde(default)] stream: Option<String> },
    Resize { id: u64, size: u64, #[serde(default)] stream: Option<String> },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub capacity_bytes: u64,
    pub alignment: u64,
    pub size_classes: Vec<u64>,
    pub strategy: Strategy,
}

impl Default for Config {
    fn default() -> Self {
        Self { capacity_bytes: 1 << 30, alignment: 256, size_classes: vec![256, 512, 1024, 2048, 4096, 8192, 16384], strategy: Strategy::BestFit }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy { #[default] BestFit, SizeClass }

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub strategy: Strategy,
    pub capacity_bytes: u64,
    pub peak_reserved_bytes: u64,
    pub peak_live_bytes: u64,
    pub requested_live_bytes_at_peak: u64,
    pub internal_fragmentation_bytes_at_peak: u64,
    pub external_fragmentation_bytes_at_peak: u64,
    pub peak_internal_fragmentation_bytes: u64,
    pub peak_external_fragmentation_bytes: u64,
    pub reuse_rate: f64,
    pub allocations: u64,
    pub reused_allocations: u64,
    pub failed_allocations: u64,
    pub failure_events: Vec<usize>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug)]
pub struct PlannerError(pub String);
impl fmt::Display for PlannerError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for PlannerError {}

pub fn parse_trace(input: &[u8]) -> Result<Trace, PlannerError> {
    if input.len() > MAX_TRACE_BYTES { return Err(PlannerError(format!("trace exceeds {MAX_TRACE_BYTES} byte limit"))); }
    let trace: Trace = serde_json::from_slice(input).map_err(|e| PlannerError(format!("invalid trace JSON: {e}")))?;
    validate_trace(&trace)?;
    Ok(trace)
}

fn validate_trace(trace: &Trace) -> Result<(), PlannerError> {
    if trace.events.len() > MAX_EVENTS { return Err(PlannerError(format!("trace exceeds {MAX_EVENTS} event limit"))); }
    for (index, event) in trace.events.iter().enumerate() {
        match event {
            Event::Allocate { size, stream, .. } | Event::Resize { size, stream, .. } => {
                if *size == 0 || *size > MAX_ALLOCATION_BYTES { return Err(PlannerError(format!("event {index}: size must be in 1..={MAX_ALLOCATION_BYTES}"))); }
                check_stream(index, stream)?;
            }
            Event::Free { stream, .. } => check_stream(index, stream)?,
        }
    }
    Ok(())
}

fn check_stream(index: usize, stream: &Option<String>) -> Result<(), PlannerError> {
    if stream.as_ref().is_some_and(|s| s.len() > 256) { return Err(PlannerError(format!("event {index}: stream tag exceeds 256 bytes"))); }
    Ok(())
}

#[derive(Clone)]
struct Block { start: u64, size: u64, requested: u64 }

pub fn replay(trace: &Trace, config: &Config) -> Result<Metrics, PlannerError> {
    validate_trace(trace)?;
    validate_config(config)?;
    let mut free = BTreeMap::new();
    let mut live: HashMap<u64, Block> = HashMap::new();
    let (mut reserved, mut live_bytes, mut req_live) = (0_u64, 0_u64, 0_u64);
    let (mut peak_reserved, mut peak_live, mut peak_req, mut peak_internal, mut peak_external) = (0, 0, 0, 0, 0);
    let (mut allocations, mut reused, mut failures) = (0_u64, 0_u64, 0_u64);
    let (mut max_internal, mut max_external) = (0_u64, 0_u64);
    let mut failure_events = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, event) in trace.events.iter().enumerate() {
        match event {
            Event::Allocate { id, size, .. } => {
                allocations += 1;
                if live.contains_key(id) { diagnostics.push(format!("event {index}: allocation id {id} is already live")); failures += 1; failure_events.push(index); continue; }
                match allocate(*size, config, &mut free, &mut reserved) {
                    Some((block, reused_range)) => {
                        if reused_range { reused += 1; }
                        live_bytes += block.size; req_live += *size; live.insert(*id, block);
                    }
                    None => { failures += 1; failure_events.push(index); }
                }
            }
            Event::Free { id, .. } => {
                if let Some(block) = live.remove(id) {
                    live_bytes -= block.size; req_live -= block.requested;
                    release(block, &mut free);
                    trim_tail(&mut free, &mut reserved);
                } else { diagnostics.push(format!("event {index}: free references non-live id {id}")); }
            }
            Event::Resize { id, size, .. } => {
                let Some(old) = live.get(id).cloned() else { diagnostics.push(format!("event {index}: resize references non-live id {id}")); continue; };
                let Some(target_size) = allocation_size(*size, config) else {
                    allocations += 1;
                    failures += 1;
                    failure_events.push(index);
                    diagnostics.push(format!("event {index}: resize target size cannot be represented by the configured policy"));
                    continue;
                };
                if target_size <= old.size {
                    live_bytes -= old.size - target_size;
                    req_live = req_live - old.requested + *size;
                    live.insert(*id, Block { start: old.start, size: target_size, requested: *size });
                    if old.size > target_size {
                        release(Block { start: old.start + target_size, size: old.size - target_size, requested: 0 }, &mut free);
                        trim_tail(&mut free, &mut reserved);
                    }
                } else {
                    allocations += 1;
                    if let Some(reused_range) = grow_in_place(*id, *size, target_size, config, &mut live, &mut free, &mut reserved) {
                        live_bytes += target_size - old.size;
                        req_live = req_live - old.requested + *size;
                        if reused_range { reused += 1; }
                    } else {
                        match allocate(*size, config, &mut free, &mut reserved) {
                            Some((block, reused_range)) => {
                                if reused_range { reused += 1; }
                                live_bytes = live_bytes - old.size + block.size;
                                req_live = req_live - old.requested + *size;
                                live.insert(*id, block);
                                release(old, &mut free);
                                trim_tail(&mut free, &mut reserved);
                            }
                            None => {
                                failures += 1;
                                failure_events.push(index);
                                diagnostics.push(format!("event {index}: resize failed and allocation {id} was retained"));
                            }
                        }
                    }
                }
            }
        }
        let internal = live_bytes.saturating_sub(req_live);
        let largest = free.values().copied().max().unwrap_or(0);
        let total_free = reserved.saturating_sub(live_bytes);
        let external = total_free.saturating_sub(largest);
        max_internal = max_internal.max(internal);
        max_external = max_external.max(external);
        if live_bytes > peak_live { peak_live = live_bytes; peak_req = req_live; peak_internal = internal; peak_external = external; }
        peak_reserved = peak_reserved.max(reserved);
    }
    Ok(Metrics { strategy: config.strategy, capacity_bytes: config.capacity_bytes, peak_reserved_bytes: peak_reserved, peak_live_bytes: peak_live, requested_live_bytes_at_peak: peak_req, internal_fragmentation_bytes_at_peak: peak_internal, external_fragmentation_bytes_at_peak: peak_external, peak_internal_fragmentation_bytes: max_internal, peak_external_fragmentation_bytes: max_external, reuse_rate: if allocations == 0 { 0.0 } else { reused as f64 / allocations as f64 }, allocations, reused_allocations: reused, failed_allocations: failures, failure_events, diagnostics })
}

fn validate_config(config: &Config) -> Result<(), PlannerError> {
    if config.capacity_bytes == 0 { return Err(PlannerError("capacity_bytes must be positive".into())); }
    if config.capacity_bytes > MAX_ALLOCATION_BYTES { return Err(PlannerError("capacity_bytes exceeds supported limit".into())); }
    if config.alignment == 0 || !config.alignment.is_power_of_two() || config.alignment > MAX_ALLOCATION_BYTES {
        return Err(PlannerError("alignment must be a power of two no larger than the supported allocation limit".into()));
    }
    if config.strategy == Strategy::SizeClass {
        if config.size_classes.is_empty() { return Err(PlannerError("size_class strategy requires at least one size class".into())); }
        if config.size_classes.iter().any(|class| *class == 0 || *class > MAX_ALLOCATION_BYTES || *class % config.alignment != 0) {
            return Err(PlannerError("size classes must be positive, within the supported limit, and multiples of alignment".into()));
        }
    }
    Ok(())
}

fn allocation_size(requested: u64, config: &Config) -> Option<u64> {
    let aligned = align_up(requested, config.alignment)?;
    if config.strategy == Strategy::SizeClass {
        config.size_classes.iter().copied().filter(|class| *class >= aligned).min()
    } else {
        Some(aligned)
    }
}

fn allocate(requested: u64, config: &Config, free: &mut BTreeMap<u64, u64>, reserved: &mut u64) -> Option<(Block, bool)> {
    let size = allocation_size(requested, config)?;
    let candidate = free.iter().filter(|(_, length)| **length >= size).min_by_key(|(start, length)| (**length, **start)).map(|(start, length)| (*start, *length));
    if let Some((start, length)) = candidate {
        free.remove(&start);
        if length > size { free.insert(start + size, length - size); }
        trim_tail(free, reserved);
        Some((Block { start, size, requested }, true))
    } else if reserved.checked_add(size)? <= config.capacity_bytes {
        let start = *reserved;
        *reserved += size;
        Some((Block { start, size, requested }, false))
    } else { None }
}

fn grow_in_place(id: u64, requested: u64, target_size: u64, config: &Config, live: &mut HashMap<u64, Block>, free: &mut BTreeMap<u64, u64>, reserved: &mut u64) -> Option<bool> {
    let old = live.get(&id)?;
    let old_start = old.start;
    let old_size = old.size;
    let old_end = old_start.checked_add(old_size)?;
    let extra = target_size - old_size;
    if let Some(length) = free.get(&old_end).copied() {
        if length >= extra {
            free.remove(&old_end);
            if length > extra { free.insert(old_end + extra, length - extra); }
            live.insert(id, Block { start: old_start, size: target_size, requested });
            trim_tail(free, reserved);
            return Some(true);
        }
    }
    if old_end == *reserved && reserved.checked_add(extra).is_some_and(|end| end <= config.capacity_bytes) {
        *reserved += extra;
        live.insert(id, Block { start: old_start, size: target_size, requested });
        return Some(false);
    }
    None
}

fn align_up(value: u64, alignment: u64) -> Option<u64> { value.checked_add(alignment - 1).map(|v| v & !(alignment - 1)) }

fn release(block: Block, free: &mut BTreeMap<u64, u64>) {
    let mut start = block.start;
    let mut size = block.size;
    if let Some((&prev_start, &prev_size)) = free.range(..start).next_back() {
        if prev_start + prev_size == start { start = prev_start; size += prev_size; free.remove(&prev_start); }
    }
    if let Some((&next_start, &next_size)) = free.range(start..).next() {
        if start + size == next_start { size += next_size; free.remove(&next_start); }
    }
    free.insert(start, size);
}

fn trim_tail(free: &mut BTreeMap<u64, u64>, reserved: &mut u64) {
    if let Some((&start, &size)) = free.iter().next_back() {
        if start + size == *reserved {
            free.remove(&start);
            *reserved = start;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trace(events: Vec<Event>) -> Trace { Trace { events } }
    fn cfg(strategy: Strategy, capacity: u64, alignment: u64) -> Config { Config { capacity_bytes: capacity, alignment, size_classes: vec![8, 16, 32], strategy } }

    #[test]
    fn best_fit_coalesces_and_reuses_a_whole_range() {
        let t = trace(vec![Event::Allocate { id: 1, size: 8, stream: None }, Event::Allocate { id: 2, size: 8, stream: None }, Event::Free { id: 1, stream: None }, Event::Free { id: 2, stream: None }, Event::Allocate { id: 3, size: 32, stream: None }]);
        let m = replay(&t, &cfg(Strategy::BestFit, 32, 8)).unwrap();
        assert_eq!(m.failed_allocations, 0);
        assert_eq!(m.peak_reserved_bytes, 32);
    }

    #[test]
    fn alignment_limits_and_invalid_free_are_diagnosed() {
        let t = trace(vec![Event::Allocate { id: 1, size: 9, stream: None }, Event::Free { id: 99, stream: None }, Event::Allocate { id: 2, size: 32, stream: None }]);
        let m = replay(&t, &cfg(Strategy::BestFit, 16, 8)).unwrap();
        assert_eq!(m.failed_allocations, 1);
        assert_eq!(m.peak_live_bytes, 16);
        assert!(m.diagnostics.iter().any(|s| s.contains("non-live id 99")));
        assert!(replay(&t, &cfg(Strategy::BestFit, 16, 3)).is_err());
    }

    #[test]
    fn repeated_replay_is_identical_and_classes_measure_internal_waste() {
        let t = trace(vec![Event::Allocate { id: 1, size: 9, stream: Some("decode".into()) }]);
        let c = cfg(Strategy::SizeClass, 32, 8);
        let a = replay(&t, &c).unwrap(); let b = replay(&t, &c).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.internal_fragmentation_bytes_at_peak, 7);
    }

    #[test]
    fn bounded_pool_reports_fragmentation_failure() {
        let t = trace(vec![
            Event::Allocate { id: 1, size: 8, stream: None },
            Event::Allocate { id: 2, size: 8, stream: None },
            Event::Allocate { id: 3, size: 8, stream: None },
            Event::Allocate { id: 4, size: 8, stream: None },
            Event::Free { id: 1, stream: None },
            Event::Free { id: 3, stream: None },
            Event::Allocate { id: 5, size: 16, stream: None },
        ]);
        let m = replay(&t, &cfg(Strategy::BestFit, 32, 8)).unwrap();
        assert_eq!(m.failed_allocations, 1);
        assert_eq!(m.failure_events, vec![6]);
        assert_eq!(m.peak_reserved_bytes, 32);
        assert_eq!(m.peak_external_fragmentation_bytes, 8);
    }

    #[test]
    fn reuse_rate_counts_reclaimed_ranges_not_repeated_ids() {
        let t = trace(vec![
            Event::Allocate { id: 1, size: 8, stream: None },
            Event::Allocate { id: 3, size: 8, stream: None },
            Event::Free { id: 1, stream: None },
            Event::Allocate { id: 2, size: 8, stream: None },
        ]);
        let metrics = replay(&t, &cfg(Strategy::BestFit, 16, 8)).unwrap();
        assert_eq!(metrics.allocations, 3);
        assert_eq!(metrics.reused_allocations, 1);
        assert_eq!(metrics.reuse_rate, 1.0 / 3.0);
    }

    #[test]
    fn resize_shrink_preserves_alignment_and_failed_growth_retains_block() {
        let shrink = trace(vec![
            Event::Allocate { id: 1, size: 32, stream: None },
            Event::Resize { id: 1, size: 9, stream: None },
            Event::Allocate { id: 2, size: 8, stream: None },
        ]);
        let shrunk = replay(&shrink, &cfg(Strategy::BestFit, 32, 8)).unwrap();
        assert_eq!(shrunk.peak_internal_fragmentation_bytes, 7);

        let growth = trace(vec![
            Event::Allocate { id: 1, size: 8, stream: None },
            Event::Allocate { id: 2, size: 8, stream: None },
            Event::Resize { id: 1, size: 16, stream: None },
            Event::Free { id: 2, stream: None },
        ]);
        let grown = replay(&growth, &cfg(Strategy::BestFit, 16, 8)).unwrap();
        assert_eq!(grown.failed_allocations, 1);
        assert_eq!(grown.requested_live_bytes_at_peak, 16);
        assert!(grown.diagnostics.iter().any(|message| message.contains("was retained")));
    }

    #[test]
    fn parser_rejects_unknown_fields_and_replay_validates_manual_traces() {
        assert!(parse_trace(br#"{"events":[],"ignored":true}"#).is_err());
        let invalid = trace(vec![Event::Allocate { id: 1, size: 0, stream: None }]);
        assert!(replay(&invalid, &cfg(Strategy::BestFit, 16, 8)).is_err());
    }
}
