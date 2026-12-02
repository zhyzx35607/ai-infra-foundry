use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Contiguous,
    Paged,
}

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
pub enum Record {
    Config {
        version: u32,
        capacity_tokens: u64,
        block_tokens: u64,
    },
    Request(Request),
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Admission {
    Admitted,
    RejectedCapacity,
    RejectedRequestTooLarge,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Outcome {
    pub id: String,
    pub admission: Admission,
    pub requested_tokens: u64,
    pub allocated_tokens: u64,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub policy: Policy,
    pub capacity_tokens: u64,
    pub peak_allocated_tokens: u64,
    pub final_allocated_tokens: u64,
    pub peak_utilization: f64,
    /// Maximum stranded free capacity observed on an unsuccessful contiguous allocation.
    pub stranded_capacity_tokens: u64,
    /// Maximum simultaneous internal fragmentation observed during replay.
    pub internal_fragmentation_tokens: u64,
    /// Number of failed admission and token-growth allocation attempts.
    pub allocation_failures: u64,
    pub retained_token_overhead: BTreeMap<String, u64>,
    pub outcomes: Vec<Outcome>,
    pub trace: Vec<String>,
}
#[derive(Debug)]
pub enum SimError {
    Invalid(&'static str),
    Overflow,
    DuplicateId(String),
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid workload: {s}"),
            Self::Overflow => f.write_str("token arithmetic overflow"),
            Self::DuplicateId(id) => write!(f, "duplicate request id: {id}"),
        }
    }
}
impl std::error::Error for SimError {}
fn add(a: u64, b: u64) -> Result<u64, SimError> {
    a.checked_add(b).ok_or(SimError::Overflow)
}
fn round_up(value: u64, quantum: u64) -> Result<u64, SimError> {
    if value == 0 {
        return Ok(0);
    }
    Ok(add(value, quantum - 1)? / quantum * quantum)
}
#[derive(Clone)]
struct Active {
    requested: u64,
    allocated: u64,
    end: u64,
    generation_end: u64,
    tokens_per_tick: u64,
    extents: Vec<(u64, u64)>,
}
fn insert_range(
    free: &mut BTreeMap<u64, u64>,
    mut start: u64,
    mut length: u64,
) -> Result<(), SimError> {
    if let Some((&left, &size)) = free.range(..start).next_back() {
        if add(left, size)? == start {
            free.remove(&left);
            start = left;
            length = add(length, size)?;
        }
    }
    if let Some((&right, &size)) = free.range(start..).next() {
        if add(start, length)? == right {
            free.remove(&right);
            length = add(length, size)?;
        }
    }
    free.insert(start, length);
    Ok(())
}
fn contiguous_allocate(need: u64, free: &mut BTreeMap<u64, u64>) -> Option<Vec<(u64, u64)>> {
    if need == 0 {
        return Some(Vec::new());
    }
    let (&start, &size) = free.iter().find(|(_, size)| **size >= need)?;
    free.remove(&start);
    if size > need {
        free.insert(start + need, size - need);
    }
    Some(vec![(start, need)])
}
fn reclaim(
    item: Active,
    policy: Policy,
    block: u64,
    free: &mut BTreeMap<u64, u64>,
    pages: &mut BTreeSet<u64>,
) -> Result<(), SimError> {
    for (start, length) in item.extents {
        if policy == Policy::Contiguous {
            insert_range(free, start, length)?;
        } else {
            let mut offset = 0;
            while offset < length {
                pages.insert(add(start, offset)?);
                offset = add(offset, block)?;
            }
        }
    }
    Ok(())
}
fn acquire(
    need: u64,
    policy: Policy,
    block: u64,
    capacity: u64,
    used: u64,
    free: &mut BTreeMap<u64, u64>,
    pages: &mut BTreeSet<u64>,
) -> Result<Option<Vec<(u64, u64)>>, SimError> {
    if need > capacity.saturating_sub(used) {
        return Ok(None);
    }
    match policy {
        Policy::Contiguous => Ok(contiguous_allocate(need, free)),
        Policy::Paged => {
            let alloc = round_up(need, block)?;
            if alloc > capacity.saturating_sub(used) {
                return Ok(None);
            }
            let mut extents = Vec::new();
            let mut left = alloc / block;
            while left > 0 {
                let Some(page) = pages.pop_first() else {
                    return Ok(None);
                };
                extents.push((page, block));
                left -= 1;
            }
            Ok(Some(extents))
        }
    }
}

/// Replays a version-1 workload. At each tick, completions precede growth, which precedes arrivals.
/// # Errors
/// Returns an error for invalid geometry, duplicate identifiers, or overflowing arithmetic.
///
/// # Panics
/// Panics only if the simulator violates an internal active-request or event-index invariant.
#[allow(clippy::too_many_lines)]
pub fn replay(config: &Config, mut requests: Vec<Request>) -> Result<Metrics, SimError> {
    if config.version != 1 {
        return Err(SimError::Invalid("unsupported trace version"));
    }
    if config.capacity_tokens == 0 || config.block_tokens == 0 {
        return Err(SimError::Invalid(
            "capacity and block size must be positive",
        ));
    }
    if config.policy == Policy::Paged && !config.capacity_tokens.is_multiple_of(config.block_tokens)
    {
        return Err(SimError::Invalid(
            "paged capacity must be a multiple of block size",
        ));
    }
    let mut seen = BTreeSet::new();
    for request in &requests {
        if request.tokens_per_tick == 0 {
            return Err(SimError::Invalid("tokens_per_tick must be positive"));
        }
        if !seen.insert(request.id.clone()) {
            return Err(SimError::DuplicateId(request.id.clone()));
        }
    }
    requests.sort_by(|a, b| a.arrival.cmp(&b.arrival).then_with(|| a.id.cmp(&b.id)));
    let mut active = BTreeMap::<String, Active>::new();
    let mut free = BTreeMap::from([(0, config.capacity_tokens)]);
    let mut pages = BTreeSet::new();
    let mut page = 0;
    while page < config.capacity_tokens {
        pages.insert(page);
        page = add(page, config.block_tokens)?;
    }
    let mut allocated = 0;
    let mut peak = 0;
    let mut internal = 0;
    let mut peak_internal = 0;
    let mut stranded = 0;
    let mut failures = 0;
    let mut outcomes: Vec<Outcome> = Vec::new();
    let mut trace = Vec::new();
    let mut overhead = BTreeMap::new();
    let mut ticks = BTreeSet::new();
    for r in &requests {
        ticks.insert(r.arrival);
        ticks.insert(add(r.arrival, r.lifetime.max(1))?);
        if r.generation_tokens > 0 {
            ticks.insert(add(r.arrival, 1)?);
        }
    }
    let mut by_arrival = BTreeMap::<u64, Vec<Request>>::new();
    for r in requests {
        by_arrival.entry(r.arrival).or_default().push(r);
    }
    let mut outcomes_by_id = BTreeMap::<String, usize>::new();
    while let Some(now) = ticks.pop_first() {
        let completed: Vec<_> = active
            .iter()
            .filter(|(_, a)| a.end <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in completed {
            let item = active.remove(&id).expect("active request");
            allocated -= item.allocated;
            internal -= item.allocated.saturating_sub(item.requested);
            reclaim(
                item,
                config.policy,
                config.block_tokens,
                &mut free,
                &mut pages,
            )?;
            trace.push(format!("{now}:complete:{id}"));
        }
        let growing: Vec<_> = active
            .iter()
            .filter(|(_, a)| a.requested < a.generation_end && now < a.end)
            .map(|(id, _)| id.clone())
            .collect();
        for id in growing {
            let item = active.get(&id).expect("active request").clone();
            let step = item
                .tokens_per_tick
                .min(item.generation_end - item.requested);
            let next_requested = add(item.requested, step)?;
            let target = if config.policy == Policy::Paged {
                round_up(next_requested, config.block_tokens)?
            } else {
                next_requested
            };
            let extra = target.saturating_sub(item.allocated);
            if extra > 0 {
                let acquired = if config.policy == Policy::Contiguous {
                    let extent = item.extents.last().copied();
                    if let Some((start, length)) = extent {
                        let end = start + length;
                        if free.get(&end).is_some_and(|size| *size >= extra) {
                            let size = free.remove(&end).expect("checked free extent");
                            if size > extra {
                                free.insert(end + extra, size - extra);
                            }
                            Some(vec![(end, extra)])
                        } else {
                            None
                        }
                    } else {
                        contiguous_allocate(extra, &mut free)
                    }
                } else {
                    let count = extra / config.block_tokens;
                    let mut found = Vec::new();
                    if u64::try_from(pages.len()).unwrap_or(u64::MAX) >= count {
                        for _ in 0..count {
                            found.push((
                                pages.pop_first().expect("page count checked"),
                                config.block_tokens,
                            ));
                        }
                        Some(found)
                    } else {
                        None
                    }
                };
                let Some(new_extents) = acquired else {
                    failures = add(failures, 1)?;
                    if config.policy == Policy::Contiguous {
                        let free_total = config.capacity_tokens - allocated;
                        let largest_hole = free.values().copied().max().unwrap_or(0);
                        stranded = stranded.max(free_total.saturating_sub(largest_hole));
                    }
                    trace.push(format!("{now}:growth_blocked:{id}:{next_requested}"));
                    let retry = add(now, 1)?;
                    if retry < item.end {
                        ticks.insert(retry);
                    }
                    continue;
                };
                let active_item = active.get_mut(&id).expect("active request");
                active_item.extents.extend(new_extents);
                active_item.allocated = target;
                allocated = add(allocated, extra)?;
                peak = peak.max(allocated);
            }
            internal = internal.saturating_sub(item.allocated.saturating_sub(item.requested));
            internal = add(internal, target.saturating_sub(next_requested))?;
            peak_internal = peak_internal.max(internal);
            let active_item = active.get_mut(&id).expect("active request");
            active_item.requested = next_requested;
            let idx = *outcomes_by_id.get(&id).expect("outcome index");
            outcomes[idx].requested_tokens = next_requested;
            outcomes[idx].allocated_tokens = active_item.allocated;
            overhead.insert(id.clone(), active_item.allocated - next_requested);
            trace.push(format!(
                "{now}:grow:{id}:{next_requested}:{}",
                active_item.allocated
            ));
            if next_requested < active_item.generation_end {
                ticks.insert(add(now, 1)?);
            }
        }
        if let Some(arrivals) = by_arrival.remove(&now) {
            for request in arrivals {
                let requested = request.prompt_tokens;
                let target = if config.policy == Policy::Paged {
                    round_up(requested, config.block_tokens)?
                } else {
                    requested
                };
                let extents = if target > config.capacity_tokens {
                    None
                } else {
                    acquire(
                        target,
                        config.policy,
                        config.block_tokens,
                        config.capacity_tokens,
                        allocated,
                        &mut free,
                        &mut pages,
                    )?
                };
                let Some(extents) = extents else {
                    failures = add(failures, 1)?;
                    if config.policy == Policy::Contiguous && target <= config.capacity_tokens {
                        let free_total = config.capacity_tokens - allocated;
                        let largest_hole = free.values().copied().max().unwrap_or(0);
                        stranded = stranded.max(free_total.saturating_sub(largest_hole));
                    }
                    outcomes.push(Outcome {
                        id: request.id.clone(),
                        admission: if target > config.capacity_tokens {
                            Admission::RejectedRequestTooLarge
                        } else {
                            Admission::RejectedCapacity
                        },
                        requested_tokens: requested,
                        allocated_tokens: 0,
                    });
                    trace.push(format!("{now}:reject:{}", request.id));
                    continue;
                };
                allocated = add(allocated, target)?;
                peak = peak.max(allocated);
                internal = add(internal, target - requested)?;
                peak_internal = peak_internal.max(internal);
                let generation_ticks = if request.generation_tokens == 0 {
                    1
                } else {
                    add(request.generation_tokens, request.tokens_per_tick - 1)?
                        / request.tokens_per_tick
                };
                let duration = request.lifetime.max(1).max(add(
                    generation_ticks,
                    u64::from(request.generation_tokens > 0),
                )?);
                let end = add(now, duration)?;
                let generation_end = add(request.prompt_tokens, request.generation_tokens)?;
                let item = Active {
                    requested,
                    allocated: target,
                    end,
                    generation_end,
                    tokens_per_tick: request.tokens_per_tick,
                    extents,
                };
                active.insert(request.id.clone(), item);
                outcomes_by_id.insert(request.id.clone(), outcomes.len());
                outcomes.push(Outcome {
                    id: request.id.clone(),
                    admission: Admission::Admitted,
                    requested_tokens: requested,
                    allocated_tokens: target,
                });
                overhead.insert(request.id.clone(), target - requested);
                trace.push(format!("{now}:admit:{}:{requested}:{target}", request.id));
                if request.generation_tokens > 0 {
                    ticks.insert(add(now, 1)?);
                }
                ticks.insert(end);
            }
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let utilization = peak as f64 / config.capacity_tokens as f64;
    Ok(Metrics {
        policy: config.policy,
        capacity_tokens: config.capacity_tokens,
        peak_allocated_tokens: peak,
        final_allocated_tokens: allocated,
        peak_utilization: utilization,
        stranded_capacity_tokens: stranded,
        internal_fragmentation_tokens: peak_internal,
        allocation_failures: failures,
        retained_token_overhead: overhead,
        outcomes,
        trace,
    })
}

/// Deterministic LCG workload generator.
#[must_use]
pub fn seeded_requests(seed: u64, count: usize) -> Vec<Request> {
    let mut state = seed;
    (0..count)
        .map(|index| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let prompt = 8 + (state >> 32) % 80;
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            Request {
                id: format!("r{index:06}"),
                arrival: index as u64 * 2,
                prompt_tokens: prompt,
                generation_tokens: 8 + (state >> 32) % 96,
                tokens_per_tick: 1 + (state >> 32) % 8,
                lifetime: 12 + (state >> 32) % 32,
            }
        })
        .collect()
}
