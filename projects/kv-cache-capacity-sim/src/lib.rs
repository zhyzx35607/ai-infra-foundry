use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Device {
    pub capacity_bytes: u64,
    pub reserved_bytes: u64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Layer {
    pub count: u64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Head {
    pub kv_heads: u64,
    pub dimension: u64,
    pub bytes_per_element: u64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Block {
    pub tokens: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub id: String,
    pub arrival: u64,
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
    pub tokens_per_tick: u64,
    pub lifetime: u64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FreePolicy {
    FirstFit,
    SmallestFit,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvictionPolicy {
    Reject,
    Oldest,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub device: Device,
    pub layers: Layer,
    pub head: Head,
    pub block: Block,
    pub free_policy: FreePolicy,
    pub eviction: EvictionPolicy,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub config: Config,
    pub requests: Vec<Request>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Admission {
    Admitted,
    RejectedCapacity,
    RejectedRequestTooLarge,
}
#[derive(Clone, Debug, Serialize)]
pub struct Outcome {
    pub id: String,
    pub admission: Admission,
    pub reason: Option<String>,
    pub allocated_bytes: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Metrics {
    pub capacity_bytes: u64,
    pub peak_allocated_bytes: u64,
    pub allocated_bytes: u64,
    pub utilization: f64,
    pub evictions: u64,
    pub fragmentation_bytes: u64,
    pub outcomes: Vec<Outcome>,
    pub trace: Vec<String>,
}
#[derive(Debug)]
pub enum SimError {
    Invalid(&'static str),
    Overflow,
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid configuration: {s}"),
            Self::Overflow => f.write_str("memory arithmetic overflow"),
        }
    }
}
impl std::error::Error for SimError {}
fn mul(a: u64, b: u64) -> Result<u64, SimError> {
    a.checked_mul(b).ok_or(SimError::Overflow)
}
fn add(a: u64, b: u64) -> Result<u64, SimError> {
    a.checked_add(b).ok_or(SimError::Overflow)
}

impl Device {
    /// Returns device capacity after reserved memory.
    ///
    /// # Errors
    /// Returns an error when reserved memory leaves no usable capacity.
    pub fn usable_bytes(self) -> Result<u64, SimError> {
        if self.capacity_bytes == 0 || self.reserved_bytes >= self.capacity_bytes {
            return Err(SimError::Invalid("device has no usable capacity"));
        }
        Ok(self.capacity_bytes - self.reserved_bytes)
    }
}
impl Config {
    /// Computes the K/V bytes held by one token across layers and heads.
    /// Computes bytes per token with checked arithmetic.
    ///
    /// # Errors
    /// Returns an error for zero dimensions or arithmetic overflow.
    pub fn bytes_per_token(&self) -> Result<u64, SimError> {
        if self.layers.count == 0
            || self.head.kv_heads == 0
            || self.head.dimension == 0
            || self.head.bytes_per_element == 0
        {
            return Err(SimError::Invalid("model dimensions must be positive"));
        }
        mul(
            mul(
                mul(self.layers.count, self.head.kv_heads)?,
                self.head.dimension,
            )?,
            mul(self.head.bytes_per_element, 2)?,
        )
    }
    /// Validates memory geometry and returns usable device capacity.
    ///
    /// # Errors
    /// Returns an error for invalid dimensions or arithmetic overflow.
    pub fn validate(&self) -> Result<u64, SimError> {
        if self.block.tokens == 0 {
            return Err(SimError::Invalid("block token count must be positive"));
        }
        let capacity = self.device.usable_bytes()?;
        mul(self.bytes_per_token()?, self.block.tokens)?;
        Ok(capacity)
    }
}

#[derive(Clone)]
struct Active {
    id: String,
    blocks: Vec<u64>,
    padding: u64,
    since: u64,
    end: u64,
}
#[allow(clippy::too_many_arguments)]
fn release(
    id: &str,
    active: &mut BTreeMap<String, Active>,
    free: &mut BTreeSet<u64>,
    allocated: &mut u64,
    block_bytes: u64,
    now: u64,
    trace: &mut Vec<String>,
    event: &str,
) -> Result<(), SimError> {
    if let Some(request) = active.remove(id) {
        let bytes = mul(request.blocks.len() as u64, block_bytes)?;
        *allocated = allocated
            .checked_sub(bytes)
            .ok_or(SimError::Invalid("allocation accounting underflow"))?;
        for block in request.blocks {
            free.insert(block);
        }
        trace.push(format!("{now}:{event}:{id}:{bytes}"));
    }
    Ok(())
}

fn allocate_blocks(
    count: u64,
    policy: FreePolicy,
    free: &mut BTreeSet<u64>,
    next: &mut u64,
) -> Result<Vec<u64>, SimError> {
    let mut selected = Vec::with_capacity(usize::try_from(count).map_err(|_| SimError::Overflow)?);
    let mut runs: Vec<Vec<u64>> = Vec::new();
    for &block in free.iter() {
        if let Some(run) = runs.last_mut() {
            if run
                .last()
                .is_some_and(|last| last.checked_add(1) == Some(block))
            {
                run.push(block);
                continue;
            }
        }
        runs.push(vec![block]);
    }
    let needed = usize::try_from(count).map_err(|_| SimError::Overflow)?;
    let fitting = runs
        .iter()
        .filter(|run| run.len() >= needed)
        .min_by_key(|run| match policy {
            FreePolicy::FirstFit => (0, run[0]),
            FreePolicy::SmallestFit => (run.len(), run[0]),
        });
    if let Some(run) = fitting {
        for &block in run.iter().take(needed) {
            free.remove(&block);
            selected.push(block);
        }
        return Ok(selected);
    }
    for _ in 0..count {
        let block = free.iter().next().copied();
        if let Some(block) = block {
            free.remove(&block);
            selected.push(block);
        } else {
            selected.push(*next);
            *next = add(*next, 1)?;
        }
    }
    Ok(selected)
}

/// Replays requests deterministically in arrival order and returns allocations, decisions, and metrics.
///
/// # Errors
/// Returns an error for invalid configuration, duplicate active identifiers, or arithmetic overflow.
#[allow(clippy::too_many_lines)]
pub fn replay(config: &Config, mut requests: Vec<Request>) -> Result<Metrics, SimError> {
    let capacity = config.validate()?;
    requests.sort_by(|a, b| a.arrival.cmp(&b.arrival).then(a.id.cmp(&b.id)));
    let bpt = config.bytes_per_token()?;
    let block_bytes = mul(bpt, config.block.tokens)?;
    let mut active: BTreeMap<String, Active> = BTreeMap::new();
    let mut free: BTreeSet<u64> = BTreeSet::new();
    let mut next = 0_u64;
    let mut allocated = 0_u64;
    let mut peak = 0_u64;
    let mut evictions = 0_u64;
    let mut outcomes = Vec::new();
    let mut trace = Vec::new();
    for req in requests {
        if req.tokens_per_tick == 0 {
            return Err(SimError::Invalid("tokens_per_tick must be positive"));
        }
        if active.contains_key(&req.id) {
            return Err(SimError::Invalid(
                "request identifiers must be unique while active",
            ));
        }
        let now = req.arrival;
        let done: Vec<_> = active
            .iter()
            .filter(|(_, r)| r.end <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in done {
            release(
                &id,
                &mut active,
                &mut free,
                &mut allocated,
                block_bytes,
                now,
                &mut trace,
                "release",
            )?;
        }
        let total = add(req.prompt_tokens, req.generation_tokens)?;
        let blocks = if total == 0 {
            0
        } else {
            add(total, config.block.tokens - 1)? / config.block.tokens
        };
        let bytes = mul(blocks, block_bytes)?;
        if bytes > capacity {
            outcomes.push(Outcome {
                id: req.id.clone(),
                admission: Admission::RejectedRequestTooLarge,
                reason: Some("request_exceeds_capacity".into()),
                allocated_bytes: 0,
            });
            trace.push(format!("{now}:reject:{}:request_exceeds_capacity", req.id));
            continue;
        }
        while add(allocated, bytes)? > capacity
            && matches!(config.eviction, EvictionPolicy::Oldest)
            && !active.is_empty()
        {
            let victim = active
                .iter()
                .min_by_key(|(_, r)| (r.since, r.id.clone()))
                .map(|(id, _)| id.clone())
                .ok_or(SimError::Invalid("eviction selection"))?;
            release(
                &victim,
                &mut active,
                &mut free,
                &mut allocated,
                block_bytes,
                now,
                &mut trace,
                "evict",
            )?;
            evictions = add(evictions, 1)?;
        }
        if add(allocated, bytes)? > capacity {
            outcomes.push(Outcome {
                id: req.id.clone(),
                admission: Admission::RejectedCapacity,
                reason: Some("capacity_exhausted".into()),
                allocated_bytes: 0,
            });
            trace.push(format!("{now}:reject:{}:capacity_exhausted", req.id));
            continue;
        }
        let allocated_blocks = allocate_blocks(blocks, config.free_policy, &mut free, &mut next)?;
        allocated = add(allocated, bytes)?;
        peak = peak.max(allocated);
        let padding = mul(
            mul(blocks, config.block.tokens)?
                .checked_sub(total)
                .ok_or(SimError::Invalid("block rounding underflow"))?,
            bpt,
        )?;
        let duration = req
            .lifetime
            .max(1)
            .max(add(total, req.tokens_per_tick - 1)? / req.tokens_per_tick);
        let end = add(now, duration)?;
        let ids = allocated_blocks
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        active.insert(
            req.id.clone(),
            Active {
                id: req.id.clone(),
                blocks: allocated_blocks,
                padding,
                since: now,
                end,
            },
        );
        outcomes.push(Outcome {
            id: req.id.clone(),
            admission: Admission::Admitted,
            reason: None,
            allocated_bytes: bytes,
        });
        trace.push(format!("{now}:admit:{}:{bytes}:{padding}:[{ids}]", req.id));
    }
    #[allow(clippy::cast_precision_loss)]
    let utilization = peak as f64 / capacity as f64;
    let fragmentation_bytes = active
        .values()
        .try_fold(0_u64, |total, request| add(total, request.padding))?;
    Ok(Metrics {
        capacity_bytes: capacity,
        peak_allocated_bytes: peak,
        allocated_bytes: allocated,
        utilization,
        evictions,
        fragmentation_bytes,
        outcomes,
        trace,
    })
}

/// Builds a stable synthetic request stream from a 64-bit seed.
#[must_use]
pub fn seeded_requests(seed: u64, count: usize) -> Vec<Request> {
    let mut state = seed;
    let mut requests = Vec::with_capacity(count);
    for index in 0..count {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let prompt = 16 + (state >> 32) % 180;
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        requests.push(Request {
            id: format!("r{index:06}"),
            arrival: (index as u64).saturating_mul(3),
            prompt_tokens: prompt,
            generation_tokens: 32 + (state >> 32) % 128,
            tokens_per_tick: 1 + (state >> 32) % 8,
            lifetime: 20 + (state >> 32) % 60,
        });
    }
    requests
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(capacity: u64, free_policy: FreePolicy, eviction: EvictionPolicy) -> Config {
        Config {
            device: Device {
                capacity_bytes: capacity,
                reserved_bytes: 0,
            },
            layers: Layer { count: 1 },
            head: Head {
                kv_heads: 1,
                dimension: 1,
                bytes_per_element: 1,
            },
            block: Block { tokens: 4 },
            free_policy,
            eviction,
        }
    }
    fn req(id: &str, arrival: u64, tokens: u64, lifetime: u64) -> Request {
        Request {
            id: id.into(),
            arrival,
            prompt_tokens: tokens,
            generation_tokens: 0,
            tokens_per_tick: 1,
            lifetime,
        }
    }
    #[test]
    fn checked_memory_geometry_rejects_invalid_and_overflow() {
        assert!(config(16, FreePolicy::FirstFit, EvictionPolicy::Reject)
            .bytes_per_token()
            .is_ok());
        let mut c = config(16, FreePolicy::FirstFit, EvictionPolicy::Reject);
        c.head.dimension = u64::MAX;
        assert!(matches!(c.bytes_per_token(), Err(SimError::Overflow)));
        c.block.tokens = 0;
        assert!(matches!(c.validate(), Err(SimError::Invalid(_))));
    }
    #[test]
    #[allow(clippy::many_single_char_names)]
    fn first_fit_admits_requests_and_reports_rounding_fragmentation() {
        let c = config(24, FreePolicy::FirstFit, EvictionPolicy::Reject);
        let mut a = req("a", 0, 1, 20);
        a.tokens_per_tick = 1;
        let mut b = req("b", 1, 1, 20);
        b.tokens_per_tick = 1;
        let mut d = req("d", 2, 1, 20);
        d.tokens_per_tick = 1;
        let m = replay(&c, vec![a, b, d]).unwrap();
        assert!(m.trace.iter().any(|e| e == "2:admit:d:8:6:[2]"));
        assert_eq!(m.fragmentation_bytes, 18);
    }
    #[test]
    #[allow(clippy::many_single_char_names)]
    fn size_aware_policy_is_accepted_and_oversize_is_explicit() {
        let c = config(24, FreePolicy::SmallestFit, EvictionPolicy::Reject);
        let request = req("huge", 0, 30, 1);
        let metrics = replay(&c, vec![request]).unwrap();
        assert_eq!(
            metrics.outcomes[0].admission,
            Admission::RejectedRequestTooLarge
        );
        assert_eq!(
            metrics.outcomes[0].reason.as_deref(),
            Some("request_exceeds_capacity")
        );
    }
    #[test]
    fn free_page_policies_choose_distinct_released_pages() {
        let mut a = req("a", 0, 16, 1);
        a.tokens_per_tick = 16;
        let mut c = req("c", 0, 12, 1);
        c.tokens_per_tick = 12;
        let requests = vec![
            a,
            req("b", 0, 8, 100),
            c,
            req("d", 0, 8, 100),
            req("e", 12, 8, 100),
        ];
        let first = replay(
            &config(256, FreePolicy::FirstFit, EvictionPolicy::Reject),
            requests.clone(),
        )
        .unwrap();
        let compact = replay(
            &config(256, FreePolicy::SmallestFit, EvictionPolicy::Reject),
            requests,
        )
        .unwrap();
        assert!(first
            .trace
            .iter()
            .any(|event| event == "12:admit:e:16:0:[0,1]"));
        assert!(compact
            .trace
            .iter()
            .any(|event| event == "12:admit:e:16:0:[6,7]"));
    }
    #[test]
    #[allow(clippy::many_single_char_names)]
    fn eviction_and_seeded_jsonl_replay_report_outcomes() {
        let c = config(16, FreePolicy::FirstFit, EvictionPolicy::Oldest);
        let mut a = req("a", 0, 4, 20);
        a.tokens_per_tick = 4;
        let mut b = req("b", 1, 4, 20);
        b.tokens_per_tick = 4;
        let mut d = req("d", 2, 4, 20);
        d.tokens_per_tick = 4;
        let m = replay(&c, vec![a, b, d]).unwrap();
        assert_eq!(m.evictions, 1);
        assert!(m.trace.iter().any(|e| e == "2:evict:a:8"));
        let x = seeded_requests(42, 5);
        assert_eq!(
            serde_json::to_string(&x).unwrap(),
            serde_json::to_string(&seeded_requests(42, 5)).unwrap()
        );
        assert_eq!(replay(&c, x).unwrap().outcomes.len(), 5);
    }
}
