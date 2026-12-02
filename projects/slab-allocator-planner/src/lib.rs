use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};

pub const MAX_TRACE_EVENTS: usize = 1_000_000;
pub const MAX_TRACE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_SIZE_CLASSES: usize = 128;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Alloc { id: u64, size: u64 },
    Free { id: u64 },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub events: Vec<Event>,
}

impl Trace {
    pub fn parse(input: &str) -> Result<Self, String> {
        if input.len() > MAX_TRACE_BYTES {
            return Err("trace exceeds byte limit".into());
        }
        let trace: Self = serde_json::from_str(input).map_err(|e| format!("invalid trace: {e}"))?;
        trace.validate()?;
        Ok(trace)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.events.len() > MAX_TRACE_EVENTS {
            return Err("trace exceeds event limit".into());
        }
        let mut live = HashMap::new();
        for event in &self.events {
            match *event {
                Event::Alloc { id, size } => {
                    if size == 0 {
                        return Err(format!("allocation {id} has zero size"));
                    }
                    if live.insert(id, ()).is_some() {
                        return Err(format!("allocation id {id} is already live"));
                    }
                }
                Event::Free { id } => {
                    if live.remove(&id).is_none() {
                        return Err(format!("free references non-live id {id}"));
                    }
                }
            }
        }
        Ok(())
    }
    pub fn synthetic(
        seed: u64,
        allocations: usize,
        max_size: u64,
        lifetime: usize,
    ) -> Result<Self, String> {
        if allocations == 0 || max_size == 0 || lifetime == 0 {
            return Err("allocations, max_size and lifetime must be positive".into());
        }
        if allocations.saturating_mul(2) > MAX_TRACE_EVENTS {
            return Err("generated trace exceeds event limit".into());
        }
        let mut rng = seed;
        let mut events = Vec::with_capacity(allocations * 2);
        for i in 0..allocations {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let size = 1 + rng % max_size;
            events.push(Event::Alloc { id: i as u64, size });
            if i >= lifetime {
                events.push(Event::Free {
                    id: (i - lifetime) as u64,
                });
            }
        }
        let start = allocations.saturating_sub(lifetime);
        for i in start..allocations {
            events.push(Event::Free { id: i as u64 });
        }
        let trace = Self { events };
        trace.validate()?;
        Ok(trace)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_page")]
    pub page_bytes: u64,
    #[serde(default = "default_classes")]
    pub size_classes: Vec<u64>,
    #[serde(default)]
    pub reuse: ReusePolicy,
}
fn default_page() -> u64 {
    4096
}
fn default_classes() -> Vec<u64> {
    vec![8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096]
}
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReusePolicy {
    #[default]
    Lifo,
    Fifo,
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.page_bytes == 0 {
            return Err("page_bytes must be positive".into());
        }
        if self.size_classes.is_empty() || self.size_classes.len() > MAX_SIZE_CLASSES {
            return Err("size_classes must contain 1..=128 entries".into());
        }
        if self
            .size_classes
            .iter()
            .any(|&c| c == 0 || c > self.page_bytes)
        {
            return Err("size classes must be positive and no larger than page_bytes".into());
        }
        if self.size_classes.windows(2).any(|w| w[0] >= w[1]) {
            return Err("size_classes must be strictly increasing".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ClassMetrics {
    pub class_bytes: u64,
    pub allocations: u64,
    pub requested_bytes: u64,
    pub allocated_bytes: u64,
    pub internal_fragmentation_bytes: u64,
    pub slab_count: u64,
    pub slots_per_slab: u64,
    pub peak_occupied_slots: u64,
    pub peak_occupancy: f64,
    pub retained_bytes: u64,
    pub reuse_count: u64,
    pub mean_reuse_distance_events: Option<f64>,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub events: usize,
    pub peak_retained_bytes: u64,
    pub classes: Vec<ClassMetrics>,
}

struct ClassState {
    metrics: ClassMetrics,
    free: VecDeque<usize>,
    last_free: BTreeMap<u64, usize>,
    slots: u64,
    page_bytes: u64,
}
pub fn simulate(trace: &Trace, config: &Config) -> Result<Report, String> {
    trace.validate()?;
    config.validate()?;
    let mut states: Vec<ClassState> = config
        .size_classes
        .iter()
        .map(|&size| {
            let slots = config.page_bytes / size;
            ClassState {
                metrics: ClassMetrics {
                    class_bytes: size,
                    allocations: 0,
                    requested_bytes: 0,
                    allocated_bytes: 0,
                    internal_fragmentation_bytes: 0,
                    slab_count: 0,
                    slots_per_slab: slots,
                    peak_occupied_slots: 0,
                    peak_occupancy: 0.0,
                    retained_bytes: 0,
                    reuse_count: 0,
                    mean_reuse_distance_events: None,
                },
                free: VecDeque::new(),
                last_free: BTreeMap::new(),
                slots,
                page_bytes: config.page_bytes,
            }
        })
        .collect();
    let mut ids: HashMap<u64, (usize, usize)> = HashMap::new();
    let mut occupied = vec![0u64; states.len()];
    let mut retained = 0u64;
    let mut peak_retained = 0u64;
    let mut reuse_distances: Vec<Vec<u64>> = vec![Vec::new(); states.len()];
    for (event_index, event) in trace.events.iter().enumerate() {
        match *event {
            Event::Alloc { id, size } => {
                let class = states
                    .iter()
                    .position(|s| s.metrics.class_bytes >= size)
                    .ok_or_else(|| format!("no size class fits allocation {id} ({size} bytes)"))?;
                let state = &mut states[class];
                let slot = if let Some(slot) = match config.reuse {
                    ReusePolicy::Lifo => state.free.pop_back(),
                    ReusePolicy::Fifo => state.free.pop_front(),
                } {
                    if let Some(freed) = state.last_free.remove(&(slot as u64)) {
                        state.metrics.reuse_count += 1;
                        reuse_distances[class].push(event_index as u64 - freed as u64);
                    }
                    slot
                } else {
                    if occupied[class].is_multiple_of(state.slots) {
                        state.metrics.slab_count += 1;
                        state.metrics.retained_bytes = state
                            .metrics
                            .slab_count
                            .checked_mul(state.page_bytes)
                            .ok_or("retained bytes overflow")?;
                        retained = retained
                            .checked_add(state.page_bytes)
                            .ok_or("retained bytes overflow")?;
                        peak_retained = peak_retained.max(retained);
                        let begin = (state.metrics.slab_count - 1) * state.slots;
                        for index in begin..begin + state.slots {
                            state.free.push_back(index as usize);
                        }
                    }
                    match config.reuse {
                        ReusePolicy::Lifo => state.free.pop_back(),
                        ReusePolicy::Fifo => state.free.pop_front(),
                    }
                    .ok_or("slab has no free slot")?
                };
                occupied[class] += 1;
                state.metrics.allocations += 1;
                state.metrics.requested_bytes = state
                    .metrics
                    .requested_bytes
                    .checked_add(size)
                    .ok_or("requested bytes overflow")?;
                state.metrics.allocated_bytes = state
                    .metrics
                    .allocated_bytes
                    .checked_add(state.metrics.class_bytes)
                    .ok_or("allocated bytes overflow")?;
                state.metrics.internal_fragmentation_bytes =
                    state.metrics.allocated_bytes - state.metrics.requested_bytes;
                state.metrics.peak_occupied_slots =
                    state.metrics.peak_occupied_slots.max(occupied[class]);
                state.metrics.peak_occupancy = state.metrics.peak_occupied_slots as f64
                    / (state.metrics.slab_count * state.slots) as f64;
                ids.insert(id, (class, slot));
            }
            Event::Free { id } => {
                let (class, slot) = ids
                    .remove(&id)
                    .ok_or_else(|| format!("free references non-live id {id}"))?;
                occupied[class] -= 1;
                let state = &mut states[class];
                state.free.push_back(slot);
                state.last_free.insert(slot as u64, event_index);
            }
        }
    }
    for (state, distances) in states.iter_mut().zip(reuse_distances) {
        state.metrics.mean_reuse_distance_events = (!distances.is_empty())
            .then(|| distances.iter().sum::<u64>() as f64 / distances.len() as f64);
    }
    Ok(Report {
        events: trace.events.len(),
        peak_retained_bytes: peak_retained,
        classes: states.into_iter().map(|s| s.metrics).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seeded_trace_is_reproducible_and_classes_change_fragmentation() {
        let trace = Trace::synthetic(42, 100, 96, 8).unwrap();
        assert_eq!(
            serde_json::to_string(&trace).unwrap(),
            serde_json::to_string(&Trace::synthetic(42, 100, 96, 8).unwrap()).unwrap()
        );
        let small = Config {
            page_bytes: 4096,
            size_classes: vec![16, 32, 64, 96],
            reuse: ReusePolicy::Lifo,
        };
        let large = Config {
            page_bytes: 4096,
            size_classes: vec![64, 128],
            reuse: ReusePolicy::Lifo,
        };
        let a = simulate(&trace, &small).unwrap();
        let b = simulate(&trace, &large).unwrap();
        assert!(
            b.classes
                .iter()
                .map(|c| c.internal_fragmentation_bytes)
                .sum::<u64>()
                > a.classes
                    .iter()
                    .map(|c| c.internal_fragmentation_bytes)
                    .sum::<u64>()
        );
        assert_eq!(a, simulate(&trace, &small).unwrap());
    }
    #[test]
    fn rejects_invalid_lifetimes_and_trace_shape() {
        assert!(Trace::parse(r#"{"events":[{"op":"free","id":1}]}"#).is_err());
        assert!(Trace::parse(r#"{"events":[{"op":"alloc","id":1,"size":0}]}"#).is_err());
    }
}
