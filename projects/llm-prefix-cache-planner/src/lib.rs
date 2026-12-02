use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub budget: u64,
    #[serde(default = "default_max_tokens")]
    pub max_input_tokens: usize,
    #[serde(default = "default_max_tenant")]
    pub max_tenant_bytes: usize,
    #[serde(default = "default_cost")]
    pub token_bytes: u64,
    #[serde(default = "default_alpha")]
    pub recency_weight: f64,
    #[serde(default = "default_alpha")]
    pub length_weight: f64,
}
fn default_max_tokens() -> usize {
    32768
}
fn default_max_tenant() -> usize {
    256
}
fn default_cost() -> u64 {
    4
}
fn default_alpha() -> f64 {
    1.0
}
impl Default for Config {
    fn default() -> Self {
        Self {
            budget: 4096,
            max_input_tokens: default_max_tokens(),
            max_tenant_bytes: default_max_tenant(),
            token_bytes: default_cost(),
            recency_weight: 1.0,
            length_weight: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Identity {
    #[default]
    Exact,
    CaseInsensitiveText,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub tenant: String,
    pub tokens: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub version: u32,
    pub requests: Vec<Request>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Frequency,
    ReuseAware,
    Recency,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TenantMetrics {
    pub requests: u64,
    pub hit_tokens: u64,
    pub requested_tokens: u64,
    pub hit_rate: f64,
    pub admitted_tokens: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub version: u32,
    pub policy: Policy,
    pub requests: u64,
    pub hit_tokens: u64,
    pub requested_tokens: u64,
    pub hit_rate: f64,
    pub admitted_tokens: u64,
    pub evictions: u64,
    pub used_bytes: u64,
    pub tenant_fairness: f64,
    pub tenants: BTreeMap<String, TenantMetrics>,
}

#[derive(Default, Clone)]
struct Candidate {
    count: u64,
    last: u64,
}
#[derive(Clone)]
struct Entry {
    count: u64,
    last: u64,
    bytes: u64,
}

fn normalize(token: &str, identity: Identity) -> String {
    match identity {
        Identity::Exact => token.to_owned(),
        Identity::CaseInsensitiveText => token.to_lowercase(),
    }
}

pub fn simulate(
    config: &Config,
    workload: &Workload,
    identity: Identity,
    policy: Policy,
) -> Result<Report, String> {
    if workload.version != VERSION {
        return Err(format!("unsupported workload version {}", workload.version));
    }
    if config.max_input_tokens == 0
        || config.max_tenant_bytes == 0
        || config.token_bytes == 0
        || !config.recency_weight.is_finite()
        || !config.length_weight.is_finite()
    {
        return Err("invalid limits or weights".into());
    }
    for request in &workload.requests {
        if request.tenant.is_empty() || request.tenant.len() > config.max_tenant_bytes {
            return Err("tenant namespace is empty or exceeds configured limit".into());
        }
        if request.tokens.len() > config.max_input_tokens {
            return Err("request exceeds configured token limit".into());
        }
    }
    let mut candidates: HashMap<(String, Vec<String>), Candidate> = HashMap::new();
    let mut cache: HashMap<(String, Vec<String>), Entry> = HashMap::new();
    let mut used = 0u64;
    let mut evictions = 0u64;
    let mut admitted_tokens = 0u64;
    let mut total_hit = 0u64;
    let mut total_requested = 0u64;
    let mut tenant_metrics: BTreeMap<String, TenantMetrics> = BTreeMap::new();
    for (tick, request) in workload.requests.iter().enumerate() {
        let metric = tenant_metrics
            .entry(request.tenant.clone())
            .or_insert(TenantMetrics {
                requests: 0,
                hit_tokens: 0,
                requested_tokens: 0,
                hit_rate: 0.0,
                admitted_tokens: 0,
            });
        metric.requests += 1;
        metric.requested_tokens += request.tokens.len() as u64;
        let tokens: Vec<String> = request
            .tokens
            .iter()
            .map(|t| normalize(t, identity))
            .collect();
        for len in 1..=tokens.len() {
            let candidate = candidates
                .entry((request.tenant.clone(), tokens[..len].to_vec()))
                .or_default();
            candidate.count = candidate.count.saturating_add(1);
            candidate.last = tick as u64;
        }
        let mut best_hit = 0;
        for len in 1..=tokens.len() {
            if cache.contains_key(&(request.tenant.clone(), tokens[..len].to_vec())) {
                best_hit = len;
            }
        }
        total_hit += best_hit as u64;
        total_requested += tokens.len() as u64;
        metric.hit_tokens += best_hit as u64;
        // Only complete observed prefixes are admission candidates. Deepest eligible prefix maximizes reuse.
        let mut choices: Vec<_> = candidates
            .iter()
            .filter(|((tenant, path), c)| {
                tenant == &request.tenant
                    && path.len() > best_hit
                    && path.len() <= tokens.len()
                    && path.as_slice() == &tokens[..path.len()]
                    && c.count > 1
            })
            .map(|(key, c)| (key.clone(), c.clone()))
            .collect();
        choices.sort_by_key(|a| std::cmp::Reverse(a.0 .1.len()));
        for (key, observed) in choices {
            if cache.contains_key(&key) {
                continue;
            }
            let bytes = (key.1.len() as u64).saturating_mul(config.token_bytes);
            if bytes > config.budget {
                continue;
            }
            while used.saturating_add(bytes) > config.budget {
                let victim = cache
                    .iter()
                    .min_by(|a, b| {
                        score(a.1, a.0 .1.len(), config, policy)
                            .total_cmp(&score(b.1, b.0 .1.len(), config, policy))
                            .then_with(|| a.0.cmp(b.0))
                    })
                    .map(|(k, _)| k.clone());
                if let Some(victim) = victim {
                    let removed = cache.remove(&victim).expect("victim exists");
                    used -= removed.bytes;
                    evictions += 1;
                } else {
                    break;
                }
            }
            if used.saturating_add(bytes) <= config.budget {
                used += bytes;
                admitted_tokens += key.1.len() as u64;
                metric.admitted_tokens += key.1.len() as u64;
                cache.insert(
                    key,
                    Entry {
                        count: observed.count,
                        last: tick as u64,
                        bytes,
                    },
                );
            }
        }
        // Touch every cached matching prefix for true request recency.
        for len in 1..=tokens.len() {
            if let Some(entry) = cache.get_mut(&(request.tenant.clone(), tokens[..len].to_vec())) {
                entry.last = tick as u64;
            }
        }
    }
    for metric in tenant_metrics.values_mut() {
        metric.hit_rate = ratio(metric.hit_tokens, metric.requested_tokens);
    }
    let tenant_rates: Vec<f64> = tenant_metrics.values().map(|m| m.hit_rate).collect();
    let fairness = if tenant_rates.is_empty() {
        1.0
    } else {
        let sum: f64 = tenant_rates.iter().sum();
        if sum == 0.0 {
            1.0
        } else {
            sum * sum
                / (tenant_rates.len() as f64 * tenant_rates.iter().map(|x| x * x).sum::<f64>())
        }
    };
    Ok(Report {
        version: VERSION,
        policy,
        requests: workload.requests.len() as u64,
        hit_tokens: total_hit,
        requested_tokens: total_requested,
        hit_rate: ratio(total_hit, total_requested),
        admitted_tokens,
        evictions,
        used_bytes: used,
        tenant_fairness: fairness,
        tenants: tenant_metrics,
    })
}
fn ratio(a: u64, b: u64) -> f64 {
    if b == 0 {
        0.0
    } else {
        a as f64 / b as f64
    }
}
fn score(entry: &Entry, len: usize, config: &Config, policy: Policy) -> f64 {
    match policy {
        Policy::Frequency => entry.count as f64 / entry.bytes as f64,
        Policy::Recency => entry.last as f64,
        Policy::ReuseAware => {
            (entry.count as f64 * (len as f64).powf(config.length_weight)) / entry.bytes as f64
                + config.recency_weight * (entry.last as f64).ln_1p()
        }
    }
}

/// Deterministic xorshift generator for repeatable benchmark scenarios.
pub fn generate(
    seed: u64,
    count: usize,
    tenants: usize,
    sharing: bool,
    prefix_len: usize,
) -> Result<Workload, String> {
    if tenants == 0 || prefix_len == 0 {
        return Err("tenants and prefix_len must be positive".into());
    }
    let mut state = seed.max(1);
    let mut requests = Vec::with_capacity(count);
    let mut shared = vec!["shared".to_string(); prefix_len];
    for i in 0..count {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let tenant = format!("tenant-{}", i % tenants);
        let mut tokens = if sharing {
            shared.clone()
        } else {
            (0..prefix_len).map(|n| format!("unique-{i}-{n}")).collect()
        };
        tokens.extend([format!("tail-{}", state % 17), format!("item-{i}")]);
        requests.push(Request { tenant, tokens });
        if !sharing {
            shared.clear();
        }
    }
    Ok(Workload {
        version: VERSION,
        requests,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_sharing_beats_unique_workload_and_is_tenant_scoped() {
        let config = Config {
            budget: 128,
            ..Config::default()
        };
        let shared = generate(419, 40, 1, true, 8).unwrap();
        let unique = generate(419, 40, 1, false, 8).unwrap();
        let first = simulate(&config, &shared, Identity::Exact, Policy::ReuseAware).unwrap();
        let repeat = simulate(&config, &shared, Identity::Exact, Policy::ReuseAware).unwrap();
        let no_sharing = simulate(&config, &unique, Identity::Exact, Policy::ReuseAware).unwrap();
        assert_eq!(first, repeat);
        assert!(first.hit_tokens > no_sharing.hit_tokens);
        assert!(first.hit_rate <= 1.0);

        let isolated = Workload {
            version: VERSION,
            requests: vec![
                Request {
                    tenant: "a".into(),
                    tokens: vec!["same".into(), "prefix".into()],
                },
                Request {
                    tenant: "b".into(),
                    tokens: vec!["same".into(), "prefix".into()],
                },
            ],
        };
        let report = simulate(&config, &isolated, Identity::Exact, Policy::Frequency).unwrap();
        assert_eq!(report.hit_tokens, 0);
    }
}
