use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
};

pub const MAX_TRACE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_EVENTS: usize = 1_000_000;
pub const MAX_ID_BYTES: usize = 128;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Event {
    Alloc {
        id: String,
        size: u64,
        #[serde(default = "default_alignment")]
        alignment: u64,
    },
    Free {
        id: String,
    },
}
fn default_alignment() -> u64 {
    1
}

pub fn parse_trace<R: Read>(reader: R, capacity: u64) -> Result<Vec<Event>, String> {
    if capacity == 0 {
        return Err("device capacity must be positive".into());
    }
    let mut limited = reader.take((MAX_TRACE_BYTES + 1) as u64);
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_TRACE_BYTES {
        return Err("trace exceeds byte limit".into());
    }
    let mut events = Vec::new();
    let mut live = BTreeSet::new();
    for (line_no, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if events.len() == MAX_EVENTS {
            return Err("trace exceeds event limit".into());
        }
        let event: Event =
            serde_json::from_slice(line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        match &event {
            Event::Alloc {
                id,
                size,
                alignment,
            } => {
                validate_id(id)?;
                if *size == 0 {
                    return Err(format!(
                        "line {}: allocation size must be positive",
                        line_no + 1
                    ));
                }
                if *size > capacity {
                    return Err(format!(
                        "line {}: allocation exceeds device capacity",
                        line_no + 1
                    ));
                }
                if *alignment == 0 || !alignment.is_power_of_two() {
                    return Err(format!(
                        "line {}: alignment must be a positive power of two",
                        line_no + 1
                    ));
                }
                if !live.insert(id.clone()) {
                    return Err(format!(
                        "line {}: allocation id {id:?} is already live",
                        line_no + 1
                    ));
                }
            }
            Event::Free { id } => {
                validate_id(id)?;
                if !live.remove(id) {
                    return Err(format!("line {}: free of unknown id {id:?}", line_no + 1));
                }
                // Sizes are tracked in the second validation pass below; this conservative parser bound
                // is replaced by exact accounting in validate_trace.
            }
        }
        events.push(event);
    }
    validate_trace(&events, capacity)?;
    Ok(events)
}
fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_ID_BYTES || id.chars().any(char::is_control) {
        Err("allocation id must be 1..128 UTF-8 bytes without control characters".into())
    } else {
        Ok(())
    }
}
fn validate_trace(events: &[Event], capacity: u64) -> Result<(), String> {
    if events.len() > MAX_EVENTS {
        return Err("trace exceeds event limit".into());
    }
    let mut live = BTreeMap::<&str, u64>::new();
    for (i, event) in events.iter().enumerate() {
        match event {
            Event::Alloc {
                id,
                size,
                alignment,
            } => {
                validate_id(id)?;
                if *size == 0 {
                    return Err(format!("line {}: allocation size must be positive", i + 1));
                }
                if *size > capacity {
                    return Err(format!(
                        "line {}: allocation exceeds device capacity",
                        i + 1
                    ));
                }
                if *alignment == 0 || !alignment.is_power_of_two() {
                    return Err(format!(
                        "line {}: alignment must be a positive power of two",
                        i + 1
                    ));
                }
                if live.contains_key(id.as_str()) {
                    return Err(format!(
                        "line {}: allocation id {id:?} is already live",
                        i + 1
                    ));
                }
                live.insert(id, *size);
            }
            Event::Free { id } => {
                live.remove(id.as_str())
                    .ok_or_else(|| format!("line {}: free of unknown id {id:?}", i + 1))?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    FirstFit,
    BestFit,
}
impl Policy {
    pub fn name(self) -> &'static str {
        match self {
            Self::FirstFit => "first_fit",
            Self::BestFit => "best_fit",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EventMetrics {
    pub event_index: usize,
    pub op: String,
    pub id: String,
    pub success: Option<bool>,
    pub used_bytes: u64,
    pub total_free_bytes: u64,
    pub largest_free_block: u64,
    pub fragmentation: f64,
    pub peak_used_bytes: u64,
    pub allocation_failures: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub policy: Policy,
    pub capacity: u64,
    pub peak_used_bytes: u64,
    pub allocation_failures: u64,
    pub metrics: Vec<EventMetrics>,
}
#[derive(Clone, Debug)]
struct Block {
    start: u64,
    size: u64,
}

pub fn simulate(events: &[Event], capacity: u64, policy: Policy) -> Result<Report, String> {
    if capacity == 0 {
        return Err("device capacity must be positive".into());
    }
    validate_trace(events, capacity)?;
    let mut free = vec![Block {
        start: 0,
        size: capacity,
    }];
    let mut allocated = BTreeMap::<String, Option<Block>>::new();
    let mut used = 0u64;
    let mut peak = 0u64;
    let mut failures = 0u64;
    let mut metrics = Vec::with_capacity(events.len());
    for (index, event) in events.iter().enumerate() {
        let (op, id, success) = match event {
            Event::Alloc {
                id,
                size,
                alignment,
            } => {
                let candidate = free
                    .iter()
                    .enumerate()
                    .filter_map(|(i, b)| {
                        let aligned = align_up(b.start, *alignment)?;
                        let end = aligned.checked_add(*size)?;
                        (end <= b.start.checked_add(b.size)?).then_some((i, aligned, end))
                    })
                    .min_by(|a, b| match policy {
                        Policy::FirstFit => a.0.cmp(&b.0),
                        Policy::BestFit => {
                            let sa = free[a.0].size - (a.1 - free[a.0].start);
                            let sb = free[b.0].size - (b.1 - free[b.0].start);
                            sa.cmp(&sb).then_with(|| a.1.cmp(&b.1))
                        }
                    });
                if let Some((slot, start, end)) = candidate {
                    let old = free.remove(slot);
                    let mut pieces = Vec::with_capacity(2);
                    if start > old.start {
                        pieces.push(Block {
                            start: old.start,
                            size: start - old.start,
                        });
                    }
                    if end < old.start + old.size {
                        pieces.push(Block {
                            start: end,
                            size: old.start + old.size - end,
                        });
                    }
                    free.splice(slot..slot, pieces);
                    allocated.insert(id.clone(), Some(Block { start, size: *size }));
                    used += size;
                    peak = peak.max(used);
                    ("alloc".to_string(), id.clone(), Some(true))
                } else {
                    failures += 1;
                    allocated.insert(id.clone(), None);
                    ("alloc".to_string(), id.clone(), Some(false))
                }
            }
            Event::Free { id } => {
                let block = allocated
                    .remove(id)
                    .ok_or_else(|| format!("free of unknown id {id:?}"))?;
                if let Some(block) = block {
                    used -= block.size;
                    free.push(block);
                    coalesce(&mut free);
                }
                ("free".to_string(), id.clone(), None)
            }
        };
        free.sort_by_key(|b| b.start);
        let total_free = capacity - used;
        let largest = free.iter().map(|b| b.size).max().unwrap_or(0);
        let fragmentation = if total_free == 0 {
            0.0
        } else {
            1.0 - (largest as f64 / total_free as f64)
        };
        metrics.push(EventMetrics {
            event_index: index,
            op,
            id,
            success,
            used_bytes: used,
            total_free_bytes: total_free,
            largest_free_block: largest,
            fragmentation,
            peak_used_bytes: peak,
            allocation_failures: failures,
        });
    }
    Ok(Report {
        policy,
        capacity,
        peak_used_bytes: peak,
        allocation_failures: failures,
        metrics,
    })
}
fn align_up(value: u64, alignment: u64) -> Option<u64> {
    value
        .checked_add(alignment - 1)
        .map(|v| v & !(alignment - 1))
}
fn coalesce(free: &mut Vec<Block>) {
    free.sort_by_key(|b| b.start);
    let mut out: Vec<Block> = Vec::with_capacity(free.len());
    for b in free.drain(..) {
        if let Some(last) = out.last_mut() {
            if last.start + last.size == b.start {
                last.size += b.size;
                continue;
            }
        }
        out.push(b);
    }
    *free = out;
}

pub fn synthetic_trace(seed: u64, count: usize, capacity: u64) -> Result<Vec<Event>, String> {
    if capacity < 8 || count > MAX_EVENTS {
        return Err(
            "synthetic workload requires capacity >= 8 and event count within limit".into(),
        );
    }
    let mut rng = seed.max(1);
    let mut live = Vec::<(String, u64)>::new();
    let mut live_bytes = 0u64;
    let mut trace = Vec::with_capacity(count);
    for i in 0..count {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        if !live.is_empty()
            && (rng.is_multiple_of(4)
                || live.len() >= 64
                || live_bytes.saturating_add(1 + (rng % (capacity.min(4096)))) > capacity)
        {
            let slot = (rng as usize) % live.len();
            let (id, size) = live.swap_remove(slot);
            live_bytes -= size;
            trace.push(Event::Free { id });
        } else {
            let id = format!("a{i}");
            let size = 1 + (rng % (capacity.min(4096)));
            let alignment = 1u64 << ((rng >> 12) % 7);
            trace.push(Event::Alloc {
                id: id.clone(),
                size,
                alignment,
            });
            live_bytes += size;
            live.push((id, size));
        }
    }
    for (id, _) in live {
        trace.push(Event::Free { id });
    }
    if trace.len() > MAX_EVENTS {
        return Err("synthetic workload exceeds event limit".into());
    }
    Ok(trace)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_free_space_can_fail_then_coalescing_recovers_it() {
        let input = concat!(
            "{\"op\":\"alloc\",\"id\":\"a\",\"size\":4}\n",
            "{\"op\":\"alloc\",\"id\":\"b\",\"size\":4}\n",
            "{\"op\":\"alloc\",\"id\":\"c\",\"size\":4}\n",
            "{\"op\":\"free\",\"id\":\"a\"}\n",
            "{\"op\":\"free\",\"id\":\"c\"}\n",
            "{\"op\":\"alloc\",\"id\":\"large\",\"size\":7}\n",
            "{\"op\":\"free\",\"id\":\"b\"}\n",
            "{\"op\":\"alloc\",\"id\":\"whole\",\"size\":12}\n"
        );
        let trace = parse_trace(input.as_bytes(), 12).unwrap();
        let report = simulate(&trace, 12, Policy::FirstFit).unwrap();
        assert_eq!(report.allocation_failures, 1);
        assert_eq!(report.metrics[5].total_free_bytes, 8);
        assert_eq!(report.metrics[5].largest_free_block, 4);
        assert_eq!(report.metrics[5].fragmentation, 0.5);
        assert_eq!(report.metrics[7].success, Some(true));
        assert_eq!(report.peak_used_bytes, 12);
    }

    #[test]
    fn parser_rejects_invalid_lifetimes_and_seeded_generation_is_repeatable() {
        assert!(parse_trace(b"{\"op\":\"free\",\"id\":\"missing\"}\n".as_slice(), 16).is_err());
        let a = synthetic_trace(42, 200, 4096).unwrap();
        let b = synthetic_trace(42, 200, 4096).unwrap();
        assert_eq!(a, b);
        assert_eq!(
            simulate(&a, 4096, Policy::BestFit).unwrap().metrics,
            simulate(&b, 4096, Policy::BestFit).unwrap().metrics
        );
    }
}
