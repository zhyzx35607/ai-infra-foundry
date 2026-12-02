use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::BufRead;

pub const MAX_REQUESTS: usize = 1_000_000;
pub const MAX_PROMPT_TOKENS: usize = 1_000_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub arrival: u64,
    pub tokens: Vec<String>,
    #[serde(default)]
    pub prompt_tokens: Option<usize>,
}

impl Request {
    fn effective_len(&self) -> Result<usize, SimError> {
        let n = self.prompt_tokens.unwrap_or(self.tokens.len());
        if n > MAX_PROMPT_TOKENS || n > self.tokens.len() {
            return Err(SimError::Invalid(format!(
                "request {} has invalid prompt_tokens",
                self.id
            )));
        }
        Ok(n)
    }
}

pub fn read_trace(reader: impl BufRead, max_requests: usize) -> Result<Vec<Request>, SimError> {
    if max_requests == 0 || max_requests > MAX_REQUESTS {
        return Err(SimError::Limit(format!(
            "max_requests must be in 1..={MAX_REQUESTS}"
        )));
    }
    let mut requests = Vec::new();
    for (line_no, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| SimError::Invalid(e.to_string()))?;
        if line.trim().is_empty() {
            continue;
        }
        if requests.len() == max_requests {
            return Err(SimError::Limit(format!(
                "trace exceeds {max_requests} requests"
            )));
        }
        let req: Request = serde_json::from_str(&line)
            .map_err(|e| SimError::Invalid(format!("line {}: {e}", line_no + 1)))?;
        if req.id.is_empty() || req.tokens.len() > MAX_PROMPT_TOKENS {
            return Err(SimError::Invalid(format!(
                "line {} has empty id or excessive tokens",
                line_no + 1
            )));
        }
        req.effective_len()?;
        requests.push(req);
    }
    requests.sort_by_key(|r| r.arrival);
    Ok(requests)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Lru,
    AdmissionAware,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    Hit,
    Miss,
    Bypassed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequestOutcome {
    pub id: String,
    pub arrival: u64,
    pub kind: OutcomeKind,
    pub reused_tokens: usize,
    pub inserted_tokens: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Metrics {
    pub requests: usize,
    pub hits: usize,
    pub misses: usize,
    pub bypassed: usize,
    pub reused_tokens: usize,
    pub prefill_tokens_avoided: usize,
    pub evictions: usize,
    pub evicted_tokens: usize,
    pub capacity_tokens: usize,
    pub peak_tokens: usize,
    pub final_tokens: usize,
    pub outcomes: Vec<RequestOutcome>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimError {
    Invalid(String),
    Limit(String),
    Overflow,
}
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) | Self::Limit(s) => f.write_str(s),
            Self::Overflow => f.write_str("counter overflow"),
        }
    }
}
impl std::error::Error for SimError {}

#[derive(Clone)]
struct Entry {
    tokens: Vec<String>,
    last_used: u64,
}

pub fn simulate(
    requests: &[Request],
    capacity: usize,
    policy: Policy,
) -> Result<Metrics, SimError> {
    let mut cache = BTreeMap::<Vec<String>, Entry>::new();
    let mut metrics = Metrics {
        capacity_tokens: capacity,
        ..Metrics::default()
    };
    let mut used = 0usize;
    for (seq, request) in requests.iter().enumerate() {
        let len = request.effective_len()?;
        if len == 0 {
            return Err(SimError::Invalid(format!(
                "request {} has empty prompt",
                request.id
            )));
        }
        let prompt = request.tokens[..len].to_vec();
        let mut best: Option<(Vec<String>, usize)> = None;
        for (prefix, entry) in &cache {
            if prefix.len() <= len
                && prefix.len() > best.as_ref().map_or(0, |(_, n)| *n)
                && prompt.starts_with(prefix)
                && entry.tokens == *prefix
            {
                best = Some((prefix.clone(), prefix.len()));
            }
        }
        let (kind, reused) = if let Some((key, n)) = best {
            cache.get_mut(&key).expect("selected key exists").last_used = seq as u64;
            (OutcomeKind::Hit, n)
        } else {
            (OutcomeKind::Miss, 0)
        };
        let candidate = prompt.clone();
        let has_future_reuse = requests.iter().skip(seq + 1).any(|next| {
            let next_len = next
                .prompt_tokens
                .unwrap_or(next.tokens.len())
                .min(next.tokens.len());
            next_len >= candidate.len() && next.tokens[..next_len].starts_with(&candidate)
        });
        let admission = match policy {
            Policy::Lru => true,
            Policy::AdmissionAware => reused > 0 || has_future_reuse,
        };
        let inserted = if admission && candidate.len() <= capacity {
            while used + candidate.len() > capacity {
                let protected = if reused > 0 {
                    Some(prompt.clone())
                } else {
                    None
                };
                let victim = cache
                    .iter()
                    .filter(|(key, _)| protected.as_ref() != Some(*key))
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| k.clone());
                let Some(victim) = victim else { break };
                let entry = cache.remove(&victim).expect("victim exists");
                used -= victim.len();
                metrics.evictions += 1;
                metrics.evicted_tokens += entry.tokens.len();
            }
            if used + candidate.len() <= capacity {
                let old = cache.insert(
                    candidate.clone(),
                    Entry {
                        tokens: candidate.clone(),
                        last_used: seq as u64,
                    },
                );
                if old.is_none() {
                    used += candidate.len();
                }
                candidate.len()
            } else {
                0
            }
        } else {
            0
        };
        let kind = if reused == 0 && inserted == 0 {
            OutcomeKind::Bypassed
        } else {
            kind
        };
        metrics.requests += 1;
        match kind {
            OutcomeKind::Hit => metrics.hits += 1,
            OutcomeKind::Miss => metrics.misses += 1,
            OutcomeKind::Bypassed => metrics.bypassed += 1,
        }
        metrics.reused_tokens += reused;
        metrics.prefill_tokens_avoided += reused;
        metrics.peak_tokens = metrics.peak_tokens.max(used);
        metrics.outcomes.push(RequestOutcome {
            id: request.id.clone(),
            arrival: request.arrival,
            kind,
            reused_tokens: reused,
            inserted_tokens: inserted,
        });
    }
    metrics.final_tokens = used;
    Ok(metrics)
}

pub fn synthetic(count: usize, seed: u64) -> Result<Vec<Request>, SimError> {
    if count == 0 || count > MAX_REQUESTS {
        return Err(SimError::Limit(format!(
            "count must be in 1..={MAX_REQUESTS}"
        )));
    }
    let mut state = seed;
    let mut requests = Vec::with_capacity(count);
    for i in 0..count {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let family = (state % 4) as usize;
        let mut tokens = vec![format!("tenant-{family}"), "system".into(), "policy".into()];
        tokens.extend((0..8).map(|j| format!("item-{}-{j}", (state >> (j % 16)) % 12)));
        requests.push(Request {
            id: format!("r{i}"),
            arrival: i as u64,
            tokens,
            prompt_tokens: None,
        });
    }
    Ok(requests)
}

pub fn capacity_sweep(
    requests: &[Request],
    capacities: &[usize],
    policy: Policy,
) -> Result<Vec<Metrics>, SimError> {
    let mut seen = BTreeSet::new();
    if capacities.iter().any(|c| !seen.insert(*c)) {
        return Err(SimError::Invalid("capacities must be unique".into()));
    }
    capacities
        .iter()
        .map(|c| simulate(requests, *c, policy))
        .collect()
}
