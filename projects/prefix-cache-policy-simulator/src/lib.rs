use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

pub const MAX_REQUESTS: usize = 100_000;
pub const MAX_PREFIX_TOKENS: usize = 16_384;
pub const MAX_MODEL_BYTES: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub model: String,
    pub tokens: Vec<u32>,
    #[serde(default)]
    pub prefill_cost_per_token: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub requests: Vec<Request>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    ExactLru,
    FrequencyAdmission,
    SubtreeAware,
}

impl Policy {
    pub const ALL: [Self; 3] = [Self::ExactLru, Self::FrequencyAdmission, Self::SubtreeAware];
}

impl fmt::Display for Policy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ExactLru => "exact_lru",
            Self::FrequencyAdmission => "frequency_admission",
            Self::SubtreeAware => "subtree_aware",
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Metrics {
    pub policy: Policy,
    pub requests: usize,
    pub full_hits: usize,
    pub partial_hits: usize,
    pub misses: usize,
    pub tokens_avoided: usize,
    pub prefill_work_avoided: f64,
    pub evictions: usize,
    pub eviction_entries: usize,
    pub churn_tokens: usize,
    pub final_tokens: usize,
    pub capacity_tokens: usize,
}

#[derive(Debug)]
pub enum SimError {
    Json(serde_json::Error),
    Invalid(String),
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(e) => write!(f, "invalid JSON: {e}"),
            Self::Invalid(e) => f.write_str(e),
        }
    }
}
impl std::error::Error for SimError {}
impl From<serde_json::Error> for SimError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

#[derive(Default, Clone)]
struct Entry {
    last: u64,
    frequency: u64,
}

struct Cache {
    policy: Policy,
    capacity: usize,
    used: usize,
    entries: HashMap<(String, Vec<u32>), Entry>,
    metrics: Metrics,
    clock: u64,
    seen: HashMap<(String, Vec<u32>), u64>,
}

impl Cache {
    fn new(policy: Policy, capacity: usize) -> Self {
        Self {
            policy,
            capacity,
            used: 0,
            entries: HashMap::new(),
            metrics: Metrics {
                policy,
                requests: 0,
                full_hits: 0,
                partial_hits: 0,
                misses: 0,
                tokens_avoided: 0,
                prefill_work_avoided: 0.0,
                evictions: 0,
                eviction_entries: 0,
                churn_tokens: 0,
                final_tokens: 0,
                capacity_tokens: capacity,
            },
            clock: 0,
            seen: HashMap::new(),
        }
    }

    fn process(&mut self, request: &Request) {
        self.clock += 1;
        self.metrics.requests += 1;
        let model = &request.model;
        let candidate = (model.clone(), request.tokens.clone());
        let prior_frequency = self.seen.get(&candidate).copied().unwrap_or(0);
        *self.seen.entry(candidate).or_default() += 1;
        let longest = (1..=request.tokens.len())
            .rev()
            .find(|&n| {
                self.entries
                    .contains_key(&(model.clone(), request.tokens[..n].to_vec()))
            })
            .unwrap_or(0);
        if longest == request.tokens.len() && longest > 0 {
            self.metrics.full_hits += 1;
        } else if longest > 0 {
            self.metrics.partial_hits += 1;
        } else {
            self.metrics.misses += 1;
        }
        self.metrics.tokens_avoided += longest;
        let cost = request.prefill_cost_per_token.unwrap_or(1.0);
        self.metrics.prefill_work_avoided += longest as f64 * cost;

        // Touch the exact requested entry and track frequency for every prefix candidate.
        let prefixes: Vec<_> = (1..=request.tokens.len())
            .map(|n| (model.clone(), request.tokens[..n].to_vec()))
            .collect();
        for key in &prefixes {
            *self.seen.entry(key.clone()).or_default() += 1;
        }
        if let Some(entry) = self
            .entries
            .get_mut(&(model.clone(), request.tokens.clone()))
        {
            entry.last = self.clock;
            entry.frequency += 1;
        }
        if request.tokens.is_empty() {
            return;
        }
        // Admit the request's full prefix chain, evicting only as much as required.
        let admission: Vec<_> = if self.policy == Policy::FrequencyAdmission && prior_frequency == 0
        {
            Vec::new()
        } else {
            prefixes.into_iter().rev().collect()
        };
        for key in admission {
            let n = key.1.len();
            if self.entries.contains_key(&key) {
                continue;
            }
            if n > self.capacity {
                continue;
            }
            while self.used + n > self.capacity {
                if !self.evict_one() {
                    break;
                }
            }
            if self.used + n <= self.capacity {
                self.used += n;
                self.entries.insert(
                    key,
                    Entry {
                        last: self.clock,
                        frequency: self
                            .seen
                            .get(&(model.clone(), request.tokens[..n].to_vec()))
                            .copied()
                            .unwrap_or(1),
                    },
                );
            }
        }
        debug_assert!(self.used <= self.capacity);
        self.metrics.final_tokens = self.used;
    }

    fn evict_one(&mut self) -> bool {
        let keys: Vec<_> = self.entries.keys().cloned().collect();
        let victim = keys.into_iter().min_by(|a, b| {
            let ea = &self.entries[a];
            let eb = &self.entries[b];
            let score = |key: &(String, Vec<u32>),
                         entry: &Entry|
             -> (u64, u64, usize, String, Vec<u32>) {
                match self.policy {
                    Policy::ExactLru => (entry.last, 0, key.1.len(), key.0.clone(), key.1.clone()),
                    Policy::FrequencyAdmission => (
                        entry.frequency,
                        entry.last,
                        key.1.len(),
                        key.0.clone(),
                        key.1.clone(),
                    ),
                    Policy::SubtreeAware => {
                        let descendants = self
                            .entries
                            .keys()
                            .filter(|other| {
                                other.0 == key.0
                                    && other.1.len() > key.1.len()
                                    && other.1.starts_with(&key.1)
                            })
                            .count() as u64;
                        let siblings = self
                            .entries
                            .keys()
                            .filter(|other| {
                                other.0 == key.0
                                    && other.1.len() == key.1.len()
                                    && other.1[..other.1.len().saturating_sub(1)]
                                        == key.1[..key.1.len().saturating_sub(1)]
                            })
                            .count() as u64;
                        (
                            entry.last.saturating_add(siblings),
                            entry
                                .frequency
                                .saturating_add(descendants.saturating_mul(4)),
                            key.1.len(),
                            key.0.clone(),
                            key.1.clone(),
                        )
                    }
                }
            };
            score(a, ea).cmp(&score(b, eb))
        });
        if let Some(victim) = victim {
            let mut removed = vec![victim.clone()];
            if self.policy == Policy::SubtreeAware {
                removed.extend(
                    self.entries
                        .keys()
                        .filter(|key| {
                            key.0 == victim.0
                                && key.1.len() > victim.1.len()
                                && key.1.starts_with(&victim.1)
                        })
                        .cloned(),
                );
            }
            for key in removed {
                if self.entries.remove(&key).is_some() {
                    self.used -= key.1.len();
                    self.metrics.churn_tokens += key.1.len();
                    self.metrics.eviction_entries += 1;
                }
            }
            self.metrics.evictions += 1;
            true
        } else {
            false
        }
    }
}

pub fn validate(trace: &Trace) -> Result<(), SimError> {
    if trace.requests.len() > MAX_REQUESTS {
        return Err(SimError::Invalid("request count exceeds limit".into()));
    }
    for (i, r) in trace.requests.iter().enumerate() {
        if r.model.is_empty() || r.model.len() > MAX_MODEL_BYTES {
            return Err(SimError::Invalid(format!(
                "request {i}: invalid model identity"
            )));
        }
        if r.tokens.len() > MAX_PREFIX_TOKENS {
            return Err(SimError::Invalid(format!(
                "request {i}: token prefix exceeds limit"
            )));
        }
        if r.prefill_cost_per_token
            .is_some_and(|v| !v.is_finite() || v < 0.0)
        {
            return Err(SimError::Invalid(format!(
                "request {i}: prefill cost must be finite and nonnegative"
            )));
        }
    }
    Ok(())
}

pub fn simulate(trace: &Trace, policy: Policy, capacity: usize) -> Result<Metrics, SimError> {
    validate(trace)?;
    let mut cache = Cache::new(policy, capacity);
    for request in &trace.requests {
        cache.process(request);
    }
    cache.metrics.final_tokens = cache.used;
    Ok(cache.metrics)
}

pub fn parse_trace_jsonl(input: &str) -> Result<Trace, SimError> {
    let mut requests = Vec::new();
    for (i, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        requests.push(
            serde_json::from_str(line)
                .map_err(|e| SimError::Invalid(format!("line {}: {e}", i + 1)))?,
        );
        if requests.len() > MAX_REQUESTS {
            return Err(SimError::Invalid("request count exceeds limit".into()));
        }
    }
    let trace = Trace { requests };
    validate(&trace)?;
    Ok(trace)
}

pub fn results_jsonl(trace: &Trace, capacity: usize) -> Result<Vec<String>, SimError> {
    let mut lines = Vec::new();
    for policy in Policy::ALL {
        lines.push(serde_json::to_string(&simulate(trace, policy, capacity)?)?);
    }
    Ok(lines)
}

pub fn generate(
    seed: u64,
    requests: usize,
    vocab: usize,
    max_len: usize,
    model_count: usize,
) -> Trace {
    let mut state = seed;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut corpus: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    let mut output = Vec::with_capacity(requests);
    let models = model_count.max(1);
    let mut unique = HashSet::new();
    for _ in 0..requests {
        let model_idx = (next() as usize) % models;
        let model = format!("model-{model_idx}");
        let len = (next() as usize % max_len.max(1)) + 1;
        let tokens = if next() % 100 < 70 && !corpus.is_empty() {
            let index = next() as usize % corpus.len();
            let base = corpus.values().nth(index).unwrap();
            let keep = (next() as usize % base.len()).max(1).min(len);
            let mut t = base[..keep].to_vec();
            while t.len() < len {
                t.push((next() as u32 % vocab.max(1) as u32) + 1);
            }
            t
        } else {
            (0..len)
                .map(|_| (next() as u32 % vocab.max(1) as u32) + 1)
                .collect()
        };
        let key = (model.clone(), tokens.clone());
        if unique.insert(key.clone()) {
            corpus.insert(corpus.len(), tokens.clone());
        }
        output.push(Request {
            model,
            tokens,
            prefill_cost_per_token: Some(1.0 + (next() % 4) as f64),
        });
    }
    Trace { requests: output }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(model: &str, tokens: &[u32]) -> Request {
        Request {
            model: model.into(),
            tokens: tokens.into(),
            prefill_cost_per_token: None,
        }
    }

    #[test]
    fn overlapping_prefixes_and_model_isolation() {
        let t = Trace {
            requests: vec![
                req("a", &[1, 2]),
                req("a", &[1, 2]),
                req("a", &[1, 2, 3]),
                req("b", &[1, 2]),
            ],
        };
        let m = simulate(&t, Policy::ExactLru, 8).unwrap();
        assert_eq!(
            (m.full_hits, m.partial_hits, m.misses, m.tokens_avoided),
            (1, 1, 2, 4)
        );
    }

    #[test]
    fn capacity_boundary_and_deterministic_tie_break() {
        let t = Trace {
            requests: vec![req("m", &[1, 2]), req("m", &[3, 4]), req("m", &[1, 2])],
        };
        let a = simulate(&t, Policy::ExactLru, 2).unwrap();
        let b = simulate(&t, Policy::ExactLru, 2).unwrap();
        assert_eq!(a, b);
        assert!(a.final_tokens <= 2);
        assert!(a.evictions > 0);
    }

    #[test]
    fn subtree_policy_can_choose_different_victim() {
        let t = Trace {
            requests: vec![
                req("m", &[1]),
                req("m", &[1]),
                req("m", &[1, 2]),
                req("m", &[1, 2]),
                req("m", &[3]),
                req("m", &[3]),
                req("m", &[3]),
                req("m", &[4, 5]),
            ],
        };
        let lru = simulate(&t, Policy::ExactLru, 4).unwrap();
        let subtree = simulate(&t, Policy::SubtreeAware, 4).unwrap();
        assert_ne!(
            (lru.tokens_avoided, lru.evictions, lru.eviction_entries),
            (
                subtree.tokens_avoided,
                subtree.evictions,
                subtree.eviction_entries
            )
        );
    }
}
