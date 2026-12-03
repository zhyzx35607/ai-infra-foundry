use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_REQUESTS: usize = 100_000;
pub const MAX_TOKENS_PER_REQUEST: usize = 1_000_000;
pub const MAX_TOTAL_TOKENS: usize = 20_000_000;
pub const MAX_MODEL_BYTES: usize = 128;
pub const MAX_REQUEST_ID_BYTES: usize = 256;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Workload {
    pub block_tokens: usize,
    pub capacity_blocks: usize,
    pub models: BTreeMap<String, ModelConfig>,
    pub requests: Vec<Request>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModelConfig {
    /// Estimated prefill work incurred per token for this model.
    #[serde(default = "one")]
    pub prefill_cost_per_token: u64,
}

fn one() -> u64 {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub timestamp: u64,
    pub id: String,
    pub model: String,
    pub tokens: Vec<u32>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Lru,
    CostAware,
}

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
    pub saved_prefill_work: u128,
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
    pub saved_prefill_work: u128,
    pub requests: Vec<RequestResult>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlannerError {
    Invalid(String),
    ArithmeticOverflow,
}

impl std::fmt::Display for PlannerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid workload: {message}"),
            Self::ArithmeticOverflow => write!(f, "accounting overflow"),
        }
    }
}

impl std::error::Error for PlannerError {}

pub fn parse_workload(input: &str) -> Result<Workload, PlannerError> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(PlannerError::Invalid("input exceeds 64 MiB".into()));
    }
    let workload: Workload =
        serde_json::from_str(input).map_err(|error| PlannerError::Invalid(error.to_string()))?;
    validate(&workload)?;
    Ok(workload)
}

pub fn validate(workload: &Workload) -> Result<(), PlannerError> {
    let invalid = |message: &str| PlannerError::Invalid(message.to_owned());

    if workload.block_tokens == 0 || workload.block_tokens > MAX_TOKENS_PER_REQUEST {
        return Err(invalid("block_tokens must be between 1 and 1,000,000"));
    }
    if workload.capacity_blocks == 0 {
        return Err(invalid("capacity_blocks must be positive"));
    }
    if workload.requests.len() > MAX_REQUESTS {
        return Err(invalid("request count exceeds 100,000"));
    }
    if workload.models.is_empty() {
        return Err(invalid("at least one model is required"));
    }
    for (name, config) in &workload.models {
        if name.is_empty() || name.len() > MAX_MODEL_BYTES || config.prefill_cost_per_token == 0 {
            return Err(invalid(
                "model names must be 1-128 bytes and prefill costs positive",
            ));
        }
    }

    let mut ids = BTreeSet::new();
    let mut total_tokens = 0usize;
    let mut previous_timestamp = 0;
    for (index, request) in workload.requests.iter().enumerate() {
        if request.id.is_empty()
            || request.id.len() > MAX_REQUEST_ID_BYTES
            || !ids.insert(request.id.as_str())
        {
            return Err(invalid("request IDs must be unique and 1-256 bytes"));
        }
        if !workload.models.contains_key(&request.model) {
            return Err(invalid("request references an unknown model"));
        }
        if request.tokens.len() > MAX_TOKENS_PER_REQUEST {
            return Err(invalid("request exceeds 1,000,000 tokens"));
        }
        total_tokens = total_tokens
            .checked_add(request.tokens.len())
            .ok_or(PlannerError::ArithmeticOverflow)?;
        if total_tokens > MAX_TOTAL_TOKENS {
            return Err(invalid("total tokens exceed 20,000,000"));
        }
        if index > 0 && request.timestamp < previous_timestamp {
            return Err(invalid(
                "requests must be ordered by nondecreasing timestamp",
            ));
        }
        previous_timestamp = request.timestamp;
    }
    Ok(())
}

/// A token-prefix trie whose edges are complete KV token blocks.
///
/// Every terminal node identifies one model-specific reusable KV block. The
/// path to that node encodes all preceding blocks, so equal blocks are shared
/// only when both model and complete token prefix match. Trie metadata is
/// separate from resident cache state and does not count toward KV capacity.
#[derive(Default)]
struct PrefixTrie {
    roots: BTreeMap<String, usize>,
    nodes: Vec<TrieNode>,
}

#[derive(Default)]
struct TrieNode {
    children: BTreeMap<Vec<u32>, usize>,
}

impl PrefixTrie {
    fn ensure_path(&mut self, model: &str, tokens: &[u32], block_tokens: usize) -> Vec<usize> {
        let mut node = if let Some(root) = self.roots.get(model) {
            *root
        } else {
            let root = self.nodes.len();
            self.nodes.push(TrieNode::default());
            self.roots.insert(model.to_owned(), root);
            root
        };
        let mut path = Vec::with_capacity(tokens.len() / block_tokens);
        for block in tokens.chunks_exact(block_tokens) {
            let next = if let Some(next) = self.nodes[node].children.get(block) {
                *next
            } else {
                let next = self.nodes.len();
                self.nodes.push(TrieNode::default());
                self.nodes[node].children.insert(block.to_vec(), next);
                next
            };
            node = next;
            path.push(node);
        }
        path
    }
}

#[derive(Clone, Copy, Debug)]
struct CacheEntry {
    last_use: u64,
    /// Estimated value: one observed access plus each cache hit, weighted by work.
    value: u128,
}

enum EvictionIndex {
    Lru(BTreeSet<(u64, usize)>),
    CostAware(BTreeSet<(u128, u64, usize)>),
}

impl EvictionIndex {
    fn new(policy: Policy) -> Self {
        match policy {
            Policy::Lru => Self::Lru(BTreeSet::new()),
            Policy::CostAware => Self::CostAware(BTreeSet::new()),
        }
    }

    fn insert(&mut self, node: usize, entry: CacheEntry) {
        match self {
            Self::Lru(order) => {
                order.insert((entry.last_use, node));
            }
            Self::CostAware(order) => {
                order.insert((entry.value, entry.last_use, node));
            }
        }
    }

    fn remove(&mut self, node: usize, entry: CacheEntry) {
        match self {
            Self::Lru(order) => {
                order.remove(&(entry.last_use, node));
            }
            Self::CostAware(order) => {
                order.remove(&(entry.value, entry.last_use, node));
            }
        }
    }

    fn victim(&self) -> Option<usize> {
        match self {
            Self::Lru(order) => order.first().map(|(_, node)| *node),
            Self::CostAware(order) => order.first().map(|(_, _, node)| *node),
        }
    }
}

struct Cache {
    entries: BTreeMap<usize, CacheEntry>,
    order: EvictionIndex,
}

impl Cache {
    fn new(policy: Policy) -> Self {
        Self {
            entries: BTreeMap::new(),
            order: EvictionIndex::new(policy),
        }
    }

    fn touch(&mut self, node: usize, now: u64, block_work: u128) -> Result<bool, PlannerError> {
        let Some(entry) = self.entries.get_mut(&node) else {
            return Ok(false);
        };
        let old_entry = *entry;
        self.order.remove(node, old_entry);
        entry.last_use = now;
        entry.value = entry
            .value
            .checked_add(block_work)
            .ok_or(PlannerError::ArithmeticOverflow)?;
        self.order.insert(node, *entry);
        Ok(true)
    }

    fn evict_one(&mut self) -> Result<(), PlannerError> {
        let node = self
            .order
            .victim()
            .ok_or_else(|| PlannerError::Invalid("cache capacity invariant failed".into()))?;
        let entry = self
            .entries
            .remove(&node)
            .ok_or_else(|| PlannerError::Invalid("eviction index invariant failed".into()))?;
        self.order.remove(node, entry);
        Ok(())
    }

    fn insert(
        &mut self,
        node: usize,
        now: u64,
        block_work: u128,
        capacity: usize,
        evictions: &mut usize,
    ) -> Result<(), PlannerError> {
        if self.entries.contains_key(&node) {
            return Ok(());
        }
        while self.entries.len() >= capacity {
            self.evict_one()?;
            *evictions = evictions
                .checked_add(1)
                .ok_or(PlannerError::ArithmeticOverflow)?;
        }
        let entry = CacheEntry {
            last_use: now,
            value: block_work,
        };
        self.entries.insert(node, entry);
        self.order.insert(node, entry);
        Ok(())
    }
}

pub fn simulate(workload: &Workload, policy: Policy) -> Result<Report, PlannerError> {
    validate(workload)?;
    let mut trie = PrefixTrie::default();
    let mut cache = Cache::new(policy);
    let mut evictions = 0usize;
    let mut peak_occupancy = 0usize;
    let mut total_blocks = 0usize;
    let mut hit_blocks_total = 0usize;
    let mut total_tokens = 0usize;
    let mut hit_tokens_total = 0usize;
    let mut saved_prefill_work = 0u128;
    let mut results = Vec::with_capacity(workload.requests.len());

    for (request_index, request) in workload.requests.iter().enumerate() {
        let now = u64::try_from(request_index)
            .map_err(|_| PlannerError::ArithmeticOverflow)?
            .checked_add(1)
            .ok_or(PlannerError::ArithmeticOverflow)?;
        let model_cost = workload.models[&request.model].prefill_cost_per_token;
        let block_work = u128::from(model_cost)
            .checked_mul(workload.block_tokens as u128)
            .ok_or(PlannerError::ArithmeticOverflow)?;
        let path = trie.ensure_path(&request.model, &request.tokens, workload.block_tokens);
        let cacheable_blocks = path.len();
        let mut hit_blocks = 0usize;
        let mut hit_mask = Vec::with_capacity(path.len());

        // A reusable prefix must be continuous from the first token block.
        // Once one block is absent, later resident blocks cannot be used
        // without the K/V context represented by every preceding block.
        for &node in &path {
            let hit = cache.touch(node, now, block_work)?;
            if hit {
                hit_blocks = hit_blocks
                    .checked_add(1)
                    .ok_or(PlannerError::ArithmeticOverflow)?;
                hit_mask.push(true);
            } else {
                hit_mask.push(false);
                hit_mask.resize(path.len(), false);
                break;
            }
        }

        let hit_tokens = hit_blocks
            .checked_mul(workload.block_tokens)
            .ok_or(PlannerError::ArithmeticOverflow)?;
        let recompute_tokens = request
            .tokens
            .len()
            .checked_sub(hit_tokens)
            .ok_or(PlannerError::ArithmeticOverflow)?;
        let saved_work = u128::try_from(hit_tokens)
            .map_err(|_| PlannerError::ArithmeticOverflow)?
            .checked_mul(u128::from(model_cost))
            .ok_or(PlannerError::ArithmeticOverflow)?;

        total_blocks = total_blocks
            .checked_add(cacheable_blocks)
            .ok_or(PlannerError::ArithmeticOverflow)?;
        hit_blocks_total = hit_blocks_total
            .checked_add(hit_blocks)
            .ok_or(PlannerError::ArithmeticOverflow)?;
        total_tokens = total_tokens
            .checked_add(request.tokens.len())
            .ok_or(PlannerError::ArithmeticOverflow)?;
        hit_tokens_total = hit_tokens_total
            .checked_add(hit_tokens)
            .ok_or(PlannerError::ArithmeticOverflow)?;
        saved_prefill_work = saved_prefill_work
            .checked_add(saved_work)
            .ok_or(PlannerError::ArithmeticOverflow)?;

        // Keep the request-start hit prefix explicit: capacity enforcement may
        // evict one of those entries while the request's misses are admitted.
        for (&node, &was_hit) in path.iter().zip(&hit_mask) {
            if !was_hit {
                cache.insert(
                    node,
                    now,
                    block_work,
                    workload.capacity_blocks,
                    &mut evictions,
                )?;
                peak_occupancy = peak_occupancy.max(cache.entries.len());
            }
        }

        results.push(RequestResult {
            timestamp: request.timestamp,
            id: request.id.clone(),
            model: request.model.clone(),
            token_count: request.tokens.len(),
            cacheable_blocks,
            hit_blocks,
            miss_blocks: cacheable_blocks - hit_blocks,
            hit_tokens,
            recompute_tokens,
            saved_prefill_work: saved_work,
        });
    }

    Ok(Report {
        policy,
        request_count: workload.requests.len(),
        total_blocks,
        hit_blocks: hit_blocks_total,
        block_hit_ratio: ratio(hit_blocks_total, total_blocks),
        total_tokens,
        hit_tokens: hit_tokens_total,
        token_hit_ratio: ratio(hit_tokens_total, total_tokens),
        evictions,
        capacity_blocks: workload.capacity_blocks,
        peak_occupancy_blocks: peak_occupancy,
        final_occupancy_blocks: cache.entries.len(),
        saved_prefill_work,
        requests: results,
    })
}

fn ratio(hit: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        hit as f64 / total as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workload(capacity_blocks: usize, requests: Vec<Request>) -> Workload {
        Workload {
            block_tokens: 2,
            capacity_blocks,
            models: BTreeMap::from([(
                "m".into(),
                ModelConfig {
                    prefill_cost_per_token: 1,
                },
            )]),
            requests,
        }
    }

    fn request(id: &str, model: &str, tokens: &[u32]) -> Request {
        Request {
            timestamp: 1,
            id: id.into(),
            model: model.into(),
            tokens: tokens.to_vec(),
        }
    }

    #[test]
    fn shared_prefix_and_partial_tail_are_accounted_exactly() {
        let workload = workload(
            8,
            vec![
                request("a", "m", &[1, 2, 3, 4, 9]),
                request("b", "m", &[1, 2, 3, 4, 8]),
            ],
        );
        let report = simulate(&workload, Policy::Lru).unwrap();
        assert_eq!(
            (
                report.requests[0].hit_blocks,
                report.requests[0].recompute_tokens
            ),
            (0, 5)
        );
        assert_eq!(
            (
                report.requests[1].hit_blocks,
                report.requests[1].hit_tokens,
                report.requests[1].recompute_tokens
            ),
            (2, 4, 1)
        );
        assert_eq!(report.saved_prefill_work, 4);
    }

    #[test]
    fn model_namespaces_do_not_share_cache_blocks() {
        let mut workload = workload(
            4,
            vec![
                request("a", "m", &[1, 2, 3, 4]),
                request("b", "other", &[1, 2, 3, 4]),
            ],
        );
        workload.models.insert(
            "other".into(),
            ModelConfig {
                prefill_cost_per_token: 1,
            },
        );
        let report = simulate(&workload, Policy::Lru).unwrap();
        assert_eq!(report.requests[1].hit_blocks, 0);
    }

    #[test]
    fn lru_evicts_oldest_and_never_exceeds_capacity() {
        let workload = workload(
            2,
            vec![
                request("a", "m", &[1, 2, 3, 4]),
                request("b", "m", &[5, 6]),
                request("c", "m", &[1, 2]),
            ],
        );
        let report = simulate(&workload, Policy::Lru).unwrap();
        assert_eq!(report.evictions, 2);
        assert_eq!(report.peak_occupancy_blocks, 2);
        assert_eq!(report.final_occupancy_blocks, 2);
        assert_eq!(report.requests[2].hit_blocks, 0);
    }

    #[test]
    fn a_later_resident_block_is_not_a_prefix_hit_after_its_parent_is_evicted() {
        let workload = workload(
            1,
            vec![
                request("a", "m", &[1, 2, 3, 4]),
                request("b", "m", &[1, 2, 3, 4]),
            ],
        );
        let report = simulate(&workload, Policy::Lru).unwrap();
        assert_eq!(report.requests[1].hit_blocks, 0);
        assert_eq!(report.requests[1].hit_tokens, 0);
        assert_eq!(report.peak_occupancy_blocks, 1);
    }

    #[test]
    fn cost_aware_keeps_an_expensive_reused_block() {
        let mut workload = workload(
            2,
            vec![
                request("cheap", "cheap", &[1, 2]),
                request("expensive", "expensive", &[9, 10]),
                request("expensive-touch", "expensive", &[9, 10]),
                request("insert", "cheap", &[3, 4]),
                request("expensive-again", "expensive", &[9, 10]),
            ],
        );
        workload.models.insert(
            "cheap".into(),
            ModelConfig {
                prefill_cost_per_token: 1,
            },
        );
        workload.models.insert(
            "expensive".into(),
            ModelConfig {
                prefill_cost_per_token: 20,
            },
        );
        let report = simulate(&workload, Policy::CostAware).unwrap();
        assert_eq!(report.requests[4].hit_blocks, 1);
        assert_eq!(report.requests[4].saved_prefill_work, 40);
    }

    #[test]
    fn saved_work_supports_large_model_costs_without_narrowing() {
        let mut workload = workload(
            1,
            vec![request("a", "m", &[1, 2]), request("b", "m", &[1, 2])],
        );
        workload.models.get_mut("m").unwrap().prefill_cost_per_token = u64::MAX;
        let report = simulate(&workload, Policy::Lru).unwrap();
        assert_eq!(report.saved_prefill_work, u128::from(u64::MAX) * 2);
    }

    #[test]
    fn parser_rejects_oversized_input_and_invalid_replay_order() {
        let oversized = format!("{{}}{}", " ".repeat(MAX_INPUT_BYTES));
        assert!(parse_workload(&oversized).is_err());
        let out_of_order = r#"{"block_tokens":2,"capacity_blocks":1,"models":{"m":{}},"requests":[{"timestamp":2,"id":"a","model":"m","tokens":[]},{"timestamp":1,"id":"b","model":"m","tokens":[]}] }"#;
        assert!(parse_workload(out_of_order).is_err());
        let unknown_model = r#"{"block_tokens":2,"capacity_blocks":1,"models":{"m":{}},"requests":[{"timestamp":1,"id":"a","model":"unknown","tokens":[]}] }"#;
        assert!(parse_workload(unknown_model).is_err());
    }

    #[test]
    fn validator_enforces_request_and_aggregate_token_limits() {
        let mut too_many_in_one = workload(
            1,
            vec![request("one", "m", &vec![0; MAX_TOKENS_PER_REQUEST + 1])],
        );
        assert!(validate(&too_many_in_one).is_err());

        too_many_in_one.requests.clear();
        for index in 0..20 {
            too_many_in_one.requests.push(Request {
                timestamp: index as u64,
                id: format!("r{index}"),
                model: "m".into(),
                tokens: vec![0; 1_000_000],
            });
        }
        assert!(validate(&too_many_in_one).is_ok());
        too_many_in_one.requests.push(Request {
            timestamp: 20,
            id: "overflow".into(),
            model: "m".into(),
            tokens: vec![0],
        });
        assert!(validate(&too_many_in_one).is_err());

        let mut too_many_requests = workload(1, Vec::new());
        too_many_requests.requests = vec![request("r", "m", &[]); MAX_REQUESTS + 1];
        assert!(validate(&too_many_requests).is_err());
    }
}
