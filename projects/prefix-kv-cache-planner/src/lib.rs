use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const MAX_REQUESTS: usize = 100_000;
pub const MAX_TOKENS_PER_REQUEST: usize = 1_000_000;
pub const MAX_TOTAL_TOKENS: usize = 20_000_000;
pub const MAX_MODEL_BYTES: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Workload {
    pub block_tokens: usize,
    pub capacity_blocks: usize,
    pub models: BTreeMap<String, ModelConfig>,
    pub requests: Vec<Request>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModelConfig {
    /// Cost in token-prefill units per token for this model.
    #[serde(default = "one")]
    pub prefill_cost_per_token: u64,
}

fn one() -> u64 { 1 }

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub timestamp: u64,
    pub id: String,
    pub model: String,
    pub tokens: Vec<u32>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy { Lru, CostAware }

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RequestResult {
    pub timestamp: u64,
    pub id: String,
    pub model: String,
    pub token_count: usize,
    pub cacheable_blocks: usize,
    pub hit_blocks: usize,
    pub miss_blocks: usize,
    pub hit_tokens: usize,
    pub recompute_tokens: usize,
    pub saved_prefill_work: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub policy: Policy,
    pub request_count: usize,
    pub total_blocks: usize,
    pub hit_blocks: usize,
    pub block_hit_ratio: f64,
    pub total_tokens: usize,
    pub hit_tokens: usize,
    pub token_hit_ratio: f64,
    pub evictions: usize,
    pub capacity_blocks: usize,
    pub peak_occupancy_blocks: usize,
    pub final_occupancy_blocks: usize,
    pub saved_prefill_work: u64,
    pub requests: Vec<RequestResult>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlannerError { Invalid(String), ArithmeticOverflow }
impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Invalid(s) => write!(f, "invalid workload: {s}"), Self::ArithmeticOverflow => write!(f, "accounting overflow") }
    }
}
impl std::error::Error for PlannerError {}

#[derive(Clone, Debug)]
struct Entry { last_use: u64, uses: u64, cost: u64 }

pub fn parse_workload(input: &str) -> Result<Workload, PlannerError> {
    if input.len() > 64 * 1024 * 1024 { return Err(PlannerError::Invalid("input exceeds 64 MiB".into())); }
    let w: Workload = serde_json::from_str(input).map_err(|e| PlannerError::Invalid(e.to_string()))?;
    validate(&w)?;
    Ok(w)
}

pub fn validate(w: &Workload) -> Result<(), PlannerError> {
    let invalid = |s: &str| PlannerError::Invalid(s.to_owned());
    if w.block_tokens == 0 || w.block_tokens > MAX_TOKENS_PER_REQUEST { return Err(invalid("block_tokens must be between 1 and 1,000,000")); }
    if w.capacity_blocks == 0 { return Err(invalid("capacity_blocks must be positive")); }
    if w.requests.len() > MAX_REQUESTS { return Err(invalid("request count exceeds 100,000")); }
    if w.models.is_empty() { return Err(invalid("at least one model is required")); }
    for (name, config) in &w.models {
        if name.is_empty() || name.len() > MAX_MODEL_BYTES || config.prefill_cost_per_token == 0 { return Err(invalid("model names must be 1-128 bytes and prefill costs positive")); }
    }
    let mut ids = BTreeSet::new();
    let mut total = 0usize;
    let mut previous_ts = 0;
    for (i, req) in w.requests.iter().enumerate() {
        if req.id.is_empty() || !ids.insert(req.id.as_str()) { return Err(invalid("request IDs must be non-empty and unique")); }
        if !w.models.contains_key(&req.model) { return Err(invalid("request references an unknown model")); }
        if req.tokens.len() > MAX_TOKENS_PER_REQUEST { return Err(invalid("request exceeds 1,000,000 tokens")); }
        total = total.checked_add(req.tokens.len()).ok_or(PlannerError::ArithmeticOverflow)?;
        if total > MAX_TOTAL_TOKENS { return Err(invalid("total tokens exceed 20,000,000")); }
        if i > 0 && req.timestamp < previous_ts { return Err(invalid("requests must be ordered by nondecreasing timestamp")); }
        previous_ts = req.timestamp;
    }
    Ok(())
}

fn block_key(model: &str, prefix: &[u32]) -> (String, Vec<u32>) { (model.to_owned(), prefix.to_vec()) }

pub fn simulate(w: &Workload, policy: Policy) -> Result<Report, PlannerError> {
    validate(w)?;
    let mut cache: HashMap<(String, Vec<u32>), Entry> = HashMap::new();
    let mut now = 0u64;
    let mut evictions = 0usize;
    let mut peak = 0usize;
    let mut blocks_total = 0usize;
    let mut blocks_hit = 0usize;
    let mut tokens_total = 0usize;
    let mut tokens_hit = 0usize;
    let mut saved = 0u64;
    let mut results = Vec::with_capacity(w.requests.len());
    for req in &w.requests {
        now = now.checked_add(1).ok_or(PlannerError::ArithmeticOverflow)?;
        let block_count = req.tokens.len() / w.block_tokens;
        let model_cost = w.models[&req.model].prefill_cost_per_token;
        let mut hit_blocks = 0;
        for idx in 0..block_count {
            let key = block_key(&req.model, &req.tokens[..(idx + 1) * w.block_tokens]);
            if let Some(entry) = cache.get_mut(&key) {
                hit_blocks += 1;
                entry.last_use = now;
                entry.uses = entry.uses.saturating_add(1);
            } else {
                break;
            }
        }
        let recompute_tokens = req.tokens.len() - hit_blocks * w.block_tokens;
        let hit_tokens = hit_blocks * w.block_tokens;
        let work = u64::try_from(hit_tokens).map_err(|_| PlannerError::ArithmeticOverflow)?.checked_mul(model_cost).ok_or(PlannerError::ArithmeticOverflow)?;
        saved = saved.checked_add(work).ok_or(PlannerError::ArithmeticOverflow)?;
        blocks_total = blocks_total.checked_add(block_count).ok_or(PlannerError::ArithmeticOverflow)?;
        blocks_hit = blocks_hit.checked_add(hit_blocks).ok_or(PlannerError::ArithmeticOverflow)?;
        tokens_total = tokens_total.checked_add(req.tokens.len()).ok_or(PlannerError::ArithmeticOverflow)?;
        tokens_hit = tokens_hit.checked_add(hit_tokens).ok_or(PlannerError::ArithmeticOverflow)?;

        // Cache complete blocks only. Add each absent prefix block, evicting until capacity is met.
        for idx in 0..block_count {
            let key = block_key(&req.model, &req.tokens[..(idx + 1) * w.block_tokens]);
            if cache.contains_key(&key) { continue; }
            while cache.len() >= w.capacity_blocks {
                let victim = cache.iter().min_by(|(ka, a), (kb, b)| {
                    match policy {
                        Policy::Lru => (a.last_use, ka).cmp(&(b.last_use, kb)),
                        Policy::CostAware => {
                            // Lowest expected avoided recomputation per occupied block is least valuable.
                            let sa = (a.cost as u128) * (a.uses as u128);
                            let sb = (b.cost as u128) * (b.uses as u128);
                            sa.cmp(&sb).then_with(|| (a.last_use, ka).cmp(&(b.last_use, kb)))
                        }
                    }
                }).map(|(k, _)| k.clone()).ok_or_else(|| PlannerError::Invalid("cache capacity invariant failed".into()))?;
                cache.remove(&victim);
                evictions = evictions.checked_add(1).ok_or(PlannerError::ArithmeticOverflow)?;
            }
            cache.insert(key, Entry { last_use: now, uses: 1, cost: model_cost.saturating_mul(w.block_tokens as u64) });
            peak = peak.max(cache.len());
        }
        results.push(RequestResult { timestamp: req.timestamp, id: req.id.clone(), model: req.model.clone(), token_count: req.tokens.len(), cacheable_blocks: block_count, hit_blocks, miss_blocks: block_count - hit_blocks, hit_tokens, recompute_tokens, saved_prefill_work: work });
    }
    Ok(Report { policy, request_count: w.requests.len(), total_blocks: blocks_total, hit_blocks: blocks_hit, block_hit_ratio: ratio(blocks_hit, blocks_total), total_tokens: tokens_total, hit_tokens: tokens_hit, token_hit_ratio: ratio(tokens_hit, tokens_total), evictions, capacity_blocks: w.capacity_blocks, peak_occupancy_blocks: peak, final_occupancy_blocks: cache.len(), saved_prefill_work: saved, requests: results })
}

fn ratio(hit: usize, total: usize) -> f64 { if total == 0 { 0.0 } else { hit as f64 / total as f64 } }

#[cfg(test)]
mod tests {
    use super::*;
    fn workload(capacity: usize, requests: Vec<Request>) -> Workload {
        Workload { block_tokens: 2, capacity_blocks: capacity, models: BTreeMap::from([("m".into(), ModelConfig { prefill_cost_per_token: 1 })]), requests }
    }
    fn req(id: &str, tokens: &[u32]) -> Request { Request { timestamp: 1, id: id.into(), model: "m".into(), tokens: tokens.to_vec() } }

    #[test]
    fn shared_prefix_and_partial_tail_are_accounted_exactly() {
        let w = workload(8, vec![req("a", &[1,2,3,4,9]), req("b", &[1,2,3,4,8])]);
        let r = simulate(&w, Policy::Lru).unwrap();
        assert_eq!((r.requests[0].hit_blocks, r.requests[0].recompute_tokens), (0, 5));
        assert_eq!((r.requests[1].hit_blocks, r.requests[1].hit_tokens, r.requests[1].recompute_tokens), (2, 4, 1));
        assert_eq!(r.saved_prefill_work, 4);
    }

    #[test]
    fn lru_evicts_oldest_and_enforces_capacity() {
        let w = workload(2, vec![req("a", &[1,2,3,4]), req("b", &[5,6]), req("c", &[1,2])]);
        let r = simulate(&w, Policy::Lru).unwrap();
        assert_eq!(r.evictions, 2);
        assert_eq!(r.peak_occupancy_blocks, 2);
        assert_eq!(r.requests[2].hit_blocks, 0);
    }

    #[test]
    fn cost_aware_prefers_reusing_expensive_model_blocks() {
        let mut w = workload(2, vec![req("cheap", &[1,2]), req("expensive", &[9,10]), req("cheap-touch", &[1,2]), req("insert", &[3,4]), req("expensive-again", &[9,10])]);
        w.models.insert("m".into(), ModelConfig { prefill_cost_per_token: 1 });
        // Distinguish model-specific value through separate configs and request model IDs.
        w.models.insert("costly".into(), ModelConfig { prefill_cost_per_token: 20 });
        w.requests[1].model = "costly".into();
        w.requests[4].model = "costly".into();
        let r = simulate(&w, Policy::CostAware).unwrap();
        assert_eq!(r.requests[4].hit_blocks, 1);
    }

    #[test]
    fn parser_enforces_limits_and_timestamp_order() {
        let bad = r#"{"block_tokens":2,"capacity_blocks":1,"models":{"m":{}},"requests":[{"timestamp":2,"id":"a","model":"m","tokens":[]},{"timestamp":1,"id":"b","model":"m","tokens":[]}]}"#;
        assert!(parse_workload(bad).is_err());
        let too_large = Workload { block_tokens: 1, capacity_blocks: 1, models: BTreeMap::from([("m".into(), ModelConfig { prefill_cost_per_token: 1 })]), requests: vec![Request { timestamp: 0, id: "x".into(), model: "m".into(), tokens: vec![0; MAX_TOKENS_PER_REQUEST + 1] }] };
        assert!(validate(&too_large).is_err());
    }
}
