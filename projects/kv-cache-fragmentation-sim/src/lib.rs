use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, fmt};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy { Contiguous, Paged }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub arrival: u64,
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
    pub tokens_per_tick: u64,
    pub lifetime: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub version: u32,
    pub capacity_tokens: u64,
    pub block_tokens: u64,
    pub policy: Policy,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record { Config { version: u32, capacity_tokens: u64, block_tokens: u64 }, Request(Request) }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Admission { Admitted, RejectedCapacity, RejectedRequestTooLarge }

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Outcome { pub id: String, pub admission: Admission, pub requested_tokens: u64, pub allocated_tokens: u64 }

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub policy: Policy,
    pub capacity_tokens: u64,
    pub peak_allocated_tokens: u64,
    pub final_allocated_tokens: u64,
    pub peak_utilization: f64,
    pub stranded_capacity_tokens: u64,
    pub internal_fragmentation_tokens: u64,
    pub allocation_failures: u64,
    pub retained_token_overhead: BTreeMap<String, u64>,
    pub outcomes: Vec<Outcome>,
    pub trace: Vec<String>,
}

#[derive(Debug)]
pub enum SimError { Invalid(&'static str), Overflow, DuplicateId(String) }
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self { Self::Invalid(s) => write!(f, "invalid workload: {s}"), Self::Overflow => f.write_str("token arithmetic overflow"), Self::DuplicateId(id) => write!(f, "duplicate request id: {id}") }
    }
}
impl std::error::Error for SimError {}
fn add(a: u64, b: u64) -> Result<u64, SimError> { a.checked_add(b).ok_or(SimError::Overflow) }
fn round_up(value: u64, quantum: u64) -> Result<u64, SimError> {
    if value == 0 { return Ok(0); }
    Ok(add(value, quantum - 1)? / quantum * quantum)
}

#[derive(Clone)]
struct Active { requested: u64, allocated: u64, end: u64, extents: Vec<(u64, u64)> }

fn allocate_contiguous(need: u64, free: &mut BTreeMap<u64, u64>, next: &mut u64) -> Option<Vec<(u64, u64)>> {
    if let Some((&start, &length)) = free.iter().find(|(_, length)| **length >= need) {
        free.remove(&start);
        if length > need { free.insert(start + need, length - need); }
        Some(vec![(start, need)])
    } else if *next <= u64::MAX - need {
        let start = *next;
        *next += need;
        Some(vec![(start, need)])
    } else { None }
}

fn allocate_paged(need: u64, block: u64, free: &mut BTreeSet<u64>, next: &mut u64) -> Result<Vec<(u64, u64)>, SimError> {
    let blocks = round_up(need, block)? / block;
    let mut extents = Vec::new();
    let mut remaining = blocks;
    while remaining > 0 {
        if let Some(start) = free.pop_first() { extents.push((start, block)); }
        else { let start = *next; *next = add(*next, block)?; extents.push((start, block)); }
        remaining -= 1;
    }
    Ok(extents)
}

fn contiguous_largest_fit(need: u64, free: &BTreeMap<u64, u64>, next: u64, capacity: u64) -> bool {
    free.values().any(|length| *length >= need) || next <= capacity.saturating_sub(need)
}

fn insert_free_range(free: &mut BTreeMap<u64, u64>, mut start: u64, mut length: u64) -> Result<(), SimError> {
    if let Some((&left_start, &left_length)) = free.range(..start).next_back() {
        if add(left_start, left_length)? == start {
            free.remove(&left_start);
            start = left_start;
            length = add(length, left_length)?;
        }
    }
    if let Some((&right_start, &right_length)) = free.range(start..).next() {
        if add(start, length)? == right_start {
            free.remove(&right_start);
            length = add(length, right_length)?;
        }
    }
    free.insert(start, length);
    Ok(())
}

/// Replays a deterministic request trace. Arrivals and completions at the same tick are ordered with completions first.
///
/// # Errors
/// Rejects unsupported versions, invalid geometry, duplicate identifiers, and overflowing event arithmetic.
#[allow(clippy::too_many_lines)]
pub fn replay(config: &Config, mut requests: Vec<Request>) -> Result<Metrics, SimError> {
    if config.version != 1 { return Err(SimError::Invalid("unsupported trace version")); }
    if config.capacity_tokens == 0 || config.block_tokens == 0 { return Err(SimError::Invalid("capacity and block size must be positive")); }
    requests.sort_by(|a, b| a.arrival.cmp(&b.arrival).then_with(|| a.id.cmp(&b.id)));
    let mut active: BTreeMap<String, Active> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut free_contiguous = BTreeMap::new();
    let mut free_pages = BTreeSet::new();
    let mut next = 0_u64;
    let mut current = 0_u64;
    let mut peak = 0_u64;
    let mut internal = 0_u64;
    let mut failures = 0_u64;
    let mut outcomes = Vec::new();
    let mut trace = Vec::new();
    let mut overhead = BTreeMap::new();
    for request in requests {
        if request.tokens_per_tick == 0 { return Err(SimError::Invalid("tokens_per_tick must be positive")); }
        if !seen.insert(request.id.clone()) { return Err(SimError::DuplicateId(request.id)); }
        let now = request.arrival;
        let completed: Vec<String> = active.iter().filter(|(_, item)| item.end <= now).map(|(id, _)| id.clone()).collect();
        for id in completed {
            if let Some(item) = active.remove(&id) {
                current -= item.allocated;
                internal -= item.allocated - item.requested;
                for (start, length) in item.extents {
                    if config.policy == Policy::Contiguous { insert_free_range(&mut free_contiguous, start, length)?; }
                    else { let mut offset = 0; while offset < length { free_pages.insert(start + offset); offset += config.block_tokens; } }
                }
                trace.push(format!("{now}:complete:{id}:{}", item.allocated));
            }
        }
        let requested = add(request.prompt_tokens, request.generation_tokens)?;
        let allocated = if config.policy == Policy::Paged { round_up(requested, config.block_tokens)? } else { requested };
        if allocated > config.capacity_tokens {
            failures = add(failures, 1)?;
            outcomes.push(Outcome { id: request.id.clone(), admission: Admission::RejectedRequestTooLarge, requested_tokens: requested, allocated_tokens: 0 });
            trace.push(format!("{now}:reject:{}:too_large", request.id));
            continue;
        }
        let free_total = config.capacity_tokens - current;
        let allocated_extents = match config.policy {
            Policy::Contiguous if allocated <= free_total && contiguous_largest_fit(allocated, &free_contiguous, next, config.capacity_tokens) => allocate_contiguous(allocated, &mut free_contiguous, &mut next),
            Policy::Paged if allocated <= free_total => Some(allocate_paged(allocated, config.block_tokens, &mut free_pages, &mut next)?),
            _ => None,
        };
        let fits = allocated_extents;
        let Some(extents) = fits else {
            failures = add(failures, 1)?;
            outcomes.push(Outcome { id: request.id.clone(), admission: Admission::RejectedCapacity, requested_tokens: requested, allocated_tokens: 0 });
            trace.push(format!("{now}:reject:{}:capacity_or_fragmentation", request.id));
            continue;
        };
        current = add(current, allocated)?;
        peak = peak.max(current);
        internal = add(internal, allocated - requested)?;
        overhead.insert(request.id.clone(), allocated - requested);
        let duration = request.lifetime.max(1).max(add(requested, request.tokens_per_tick - 1)? / request.tokens_per_tick).max(2);
        let end = add(now, duration)?;
        let desc = extents.iter().map(|(start, len)| format!("{start}+{len}")).collect::<Vec<_>>().join(",");
        active.insert(request.id.clone(), Active { requested, allocated, end, extents });
        outcomes.push(Outcome { id: request.id.clone(), admission: Admission::Admitted, requested_tokens: requested, allocated_tokens: allocated });
        trace.push(format!("{now}:admit:{}:{requested}:{allocated}:[{desc}]", request.id));
    }
    let free_capacity = config.capacity_tokens - current;
    let stranded = if config.policy == Policy::Contiguous {
        let largest_hole = free_contiguous.values().copied().max().unwrap_or(0);
        free_capacity.saturating_sub(largest_hole)
    } else { 0 };
    #[allow(clippy::cast_precision_loss)]
    let utilization = peak as f64 / config.capacity_tokens as f64;
    Ok(Metrics { policy: config.policy, capacity_tokens: config.capacity_tokens, peak_allocated_tokens: peak, final_allocated_tokens: current, peak_utilization: utilization,
        stranded_capacity_tokens: stranded, internal_fragmentation_tokens: internal, allocation_failures: failures, retained_token_overhead: overhead, outcomes, trace })
}

/// Deterministic LCG workload generator.
#[must_use]
pub fn seeded_requests(seed: u64, count: usize) -> Vec<Request> {
    let mut state = seed;
    (0..count).map(|index| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let prompt = 8 + (state >> 32) % 80;
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        Request { id: format!("r{index:06}"), arrival: index as u64 * 2, prompt_tokens: prompt, generation_tokens: 8 + (state >> 32) % 96, tokens_per_tick: 1 + (state >> 32) % 8, lifetime: 12 + (state >> 32) % 32 }
    }).collect()
}
