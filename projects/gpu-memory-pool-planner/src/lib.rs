use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

pub const MAX_TRACE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_EVENTS: usize = 1_000_000;
pub const MAX_ALLOCATION_BYTES: u64 = 1 << 40;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Event {
    Allocate { id: u64, size: u64, #[serde(default)] stream: Option<String> },
    Free { id: u64, #[serde(default)] stream: Option<String> },
    Resize { id: u64, size: u64, #[serde(default)] stream: Option<String> },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Trace {
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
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
    Ok(trace)
}

fn check_stream(index: usize, stream: &Option<String>) -> Result<(), PlannerError> {
    if stream.as_ref().is_some_and(|s| s.len() > 256) { return Err(PlannerError(format!("event {index}: stream tag exceeds 256 bytes"))); }
    Ok(())
}

#[derive(Clone)]
struct Block { start: u64, size: u64, requested: u64 }

pub fn replay(trace: &Trace, config: &Config) -> Result<Metrics, PlannerError> {
    if config.capacity_bytes == 0 { return Err(PlannerError("capacity_bytes must be positive".into())); }
    if config.alignment == 0 || !config.alignment.is_power_of_two() { return Err(PlannerError("alignment must be a positive power of two".into())); }
    if config.capacity_bytes > MAX_ALLOCATION_BYTES { return Err(PlannerError("capacity_bytes exceeds supported limit".into())); }
    if config.strategy == Strategy::SizeClass && (config.size_classes.is_empty() || config.size_classes.contains(&0)) {
        return Err(PlannerError("size_class strategy requires positive size_classes".into()));
    }
    let mut free = BTreeMap::new();
    let mut live: HashMap<u64, Block> = HashMap::new();
    let (mut reserved, mut live_bytes, mut req_live) = (0_u64, 0_u64, 0_u64);
    let (mut peak_reserved, mut peak_live, mut peak_req, mut peak_internal, mut peak_external) = (0, 0, 0, 0, 0);
    let (mut allocations, mut reused, mut failures) = (0_u64, 0_u64, 0_u64);
    let mut failure_events = Vec::new();
    let mut diagnostics = Vec::new();
    let mut previous_live = BTreeSet::new();
    for (index, event) in trace.events.iter().enumerate() {
        match event {
            Event::Allocate { id, size, .. } => {
                if live.contains_key(id) { diagnostics.push(format!("event {index}: allocation id {id} is already live")); failures += 1; failure_events.push(index); continue; }
                allocations += 1;
                match allocate(*size, config, &mut free, &mut reserved) {
                    Some(block) => {
                        if previous_live.contains(id) { reused += 1; }
                        live_bytes += block.size; req_live += *size; live.insert(*id, block);
                    }
                    None => { failures += 1; failure_events.push(index); }
                }
            }
            Event::Free { id, .. } => {
                if let Some(block) = live.remove(id) {
                    previous_live.insert(*id); live_bytes -= block.size; req_live -= block.requested;
                    release(block, &mut free);
                    trim_tail(&mut free, &mut reserved);
                } else { diagnostics.push(format!("event {index}: free references non-live id {id}")); }
            }
            Event::Resize { id, size, .. } => {
                if *size == 0 || *size > MAX_ALLOCATION_BYTES { return Err(PlannerError(format!("event {index}: resize size out of bounds"))); }
                let Some(old) = live.remove(id) else { diagnostics.push(format!("event {index}: resize references non-live id {id}")); continue; };
                if *size <= old.size {
                    live_bytes -= old.size - *size; req_live = req_live - old.requested + *size;
                    let resized = Block { start: old.start, size: *size, requested: *size };
                    if old.size > *size { release(Block { start: old.start + *size, size: old.size - *size, requested: 0 }, &mut free); trim_tail(&mut free, &mut reserved); }
                    live.insert(*id, resized);
                } else {
                    let old_size = old.size;
                    let old_requested = old.requested;
                    release(old, &mut free);
                    live_bytes -= old_size;
                    trim_tail(&mut free, &mut reserved);
                    match allocate(*size, config, &mut free, &mut reserved) {
                        Some(block) => { live_bytes += block.size; req_live = req_live - block.requested + *size; live.insert(*id, block); }
                        None => { failures += 1; failure_events.push(index); diagnostics.push(format!("event {index}: resize failed and allocation {id} was released")); req_live = req_live.saturating_sub(old_requested); }
                    }
                }
            }
        }
        let internal = live_bytes.saturating_sub(req_live);
        let largest = free.values().copied().max().unwrap_or(0);
        let total_free = reserved.saturating_sub(live_bytes);
        let external = total_free.saturating_sub(largest);
        if live_bytes > peak_live { peak_live = live_bytes; peak_req = req_live; peak_internal = internal; peak_external = external; }
        peak_reserved = peak_reserved.max(reserved);
    }
    Ok(Metrics { strategy: config.strategy, capacity_bytes: config.capacity_bytes, peak_reserved_bytes: peak_reserved, peak_live_bytes: peak_live, requested_live_bytes_at_peak: peak_req, internal_fragmentation_bytes_at_peak: peak_internal, external_fragmentation_bytes_at_peak: peak_external, reuse_rate: if allocations == 0 { 0.0 } else { reused as f64 / allocations as f64 }, allocations, reused_allocations: reused, failed_allocations: failures, failure_events, diagnostics })
}

fn allocate(requested: u64, config: &Config, free: &mut BTreeMap<u64, u64>, reserved: &mut u64) -> Option<Block> {
    let aligned = align_up(requested, config.alignment)?;
    let size = if config.strategy == Strategy::SizeClass { *config.size_classes.iter().filter(|c| **c >= aligned).min()? } else { aligned };
    let candidate = free.iter().filter(|(_, length)| **length >= size).min_by_key(|(start, length)| (**length, **start)).map(|(start, length)| (*start, *length));
    if let Some((start, length)) = candidate {
        free.remove(&start);
        if length > size { free.insert(start + size, length - size); }
        trim_tail(free, reserved);
        Some(Block { start, size, requested })
    } else if reserved.checked_add(size)? <= config.capacity_bytes {
        let start = *reserved;
        *reserved += size;
        Some(Block { start, size, requested })
    } else { None }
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
            Event::Free { id: 1, stream: None },
            Event::Free { id: 3, stream: None },
            Event::Allocate { id: 4, size: 16, stream: None },
        ]);
        let m = replay(&t, &cfg(Strategy::BestFit, 24, 8)).unwrap();
        assert_eq!(m.failed_allocations, 1);
        assert_eq!(m.failure_events, vec![5]);
        assert_eq!(m.peak_reserved_bytes, 24);
    }
}
