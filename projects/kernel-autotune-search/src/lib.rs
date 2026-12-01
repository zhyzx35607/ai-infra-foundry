use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub name: String,
    pub elements: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HardwareLimits {
    pub max_threads_per_block: u32,
    pub max_shared_memory_bytes: u64,
    pub max_registers_per_block: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(deny_unknown_fields)]
pub struct CandidateConfig {
    pub block_threads: u32,
    pub shared_memory_bytes: u64,
    pub registers_per_thread: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub config: CandidateConfig,
    pub latency_ms: Option<f64>,
    pub throughput_items_per_second: Option<f64>,
    pub resource_units: Option<f64>,
    #[serde(default)]
    pub valid: bool,
    #[serde(default)]
    pub rung: u32,
}

impl Observation {
    pub fn validate(&self) -> Result<(), SearchError> {
        for (label, value) in [
            ("latency_ms", self.latency_ms),
            (
                "throughput_items_per_second",
                self.throughput_items_per_second,
            ),
            ("resource_units", self.resource_units),
        ] {
            if value.is_some_and(|v| !v.is_finite() || v < 0.0) {
                return Err(SearchError(format!(
                    "{label} must be finite and nonnegative"
                )));
            }
        }
        Ok(())
    }
    fn complete(&self) -> bool {
        self.valid
            && self.latency_ms.is_some()
            && self.throughput_items_per_second.is_some()
            && self.resource_units.is_some()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResourceEstimate {
    pub threads: u32,
    pub shared_memory_bytes: u64,
    pub registers: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Evaluation {
    pub config: CandidateConfig,
    pub feasible: bool,
    pub reason: Option<String>,
    pub observation: Option<Observation>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PolicyResult {
    pub policy: String,
    pub evaluations: usize,
    pub budget: usize,
    pub ranking: Vec<Evaluation>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReplayReport {
    pub seed: u64,
    pub exhaustive: PolicyResult,
    pub random: PolicyResult,
    pub successive_halving: PolicyResult,
    pub pareto: Vec<Evaluation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchError(pub String);
impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SearchError {}

pub fn validate_inputs(
    workload: &Workload,
    limits: &HardwareLimits,
    candidates: &[CandidateConfig],
    observations: &[Observation],
) -> Result<(), SearchError> {
    if workload.name.trim().is_empty() || workload.name.len() > 128 || workload.elements == 0 {
        return Err(SearchError(
            "workload name and element count must be valid".into(),
        ));
    }
    if limits.max_threads_per_block == 0 {
        return Err(SearchError("hardware thread limit must be positive".into()));
    }
    if candidates.is_empty() || candidates.len() > 1_000_000 {
        return Err(SearchError(
            "candidate set must contain 1..=1,000,000 configurations".into(),
        ));
    }
    for o in observations {
        o.validate()?;
    }
    Ok(())
}

pub fn estimate_resources(config: &CandidateConfig) -> Result<ResourceEstimate, SearchError> {
    let registers = u64::from(config.block_threads)
        .checked_mul(u64::from(config.registers_per_thread))
        .ok_or_else(|| SearchError("register estimate overflow".into()))?;
    Ok(ResourceEstimate {
        threads: config.block_threads,
        shared_memory_bytes: config.shared_memory_bytes,
        registers,
    })
}

fn assess(config: &CandidateConfig, limits: &HardwareLimits) -> Result<(), String> {
    let estimate = estimate_resources(config).map_err(|e| e.to_string())?;
    if estimate.threads == 0 {
        return Err("block_threads must be positive".into());
    }
    if estimate.threads > limits.max_threads_per_block {
        return Err("block thread limit exceeded".into());
    }
    if estimate.shared_memory_bytes > limits.max_shared_memory_bytes {
        return Err("shared-memory limit exceeded".into());
    }
    if estimate.registers > limits.max_registers_per_block {
        return Err("register limit exceeded".into());
    }
    Ok(())
}

fn best_observations(observations: &[Observation]) -> BTreeMap<CandidateConfig, Observation> {
    let mut best = BTreeMap::new();
    for o in observations.iter().filter(|o| o.complete()) {
        let replace = best.get(&o.config).is_none_or(|old: &Observation| {
            (o.rung, o.latency_ms.unwrap_or(f64::INFINITY))
                < (old.rung, old.latency_ms.unwrap_or(f64::INFINITY))
        });
        if replace {
            best.insert(o.config.clone(), o.clone());
        }
    }
    best
}

fn evaluate(
    config: &CandidateConfig,
    limits: &HardwareLimits,
    measured: &BTreeMap<CandidateConfig, Observation>,
) -> Evaluation {
    match assess(config, limits) {
        Err(reason) => Evaluation {
            config: config.clone(),
            feasible: false,
            reason: Some(reason),
            observation: None,
        },
        Ok(()) => Evaluation {
            config: config.clone(),
            feasible: true,
            reason: None,
            observation: measured.get(config).cloned(),
        },
    }
}

fn rank(entries: &mut [Evaluation]) {
    entries.sort_by(|a, b| {
        let metric = |e: &Evaluation| {
            e.observation
                .as_ref()
                .and_then(|o| o.latency_ms)
                .unwrap_or(f64::INFINITY)
        };
        metric(a)
            .total_cmp(&metric(b))
            .then_with(|| a.config.cmp(&b.config))
    });
}

pub fn pareto_front(entries: &[Evaluation]) -> Vec<Evaluation> {
    let complete: Vec<_> = entries
        .iter()
        .filter(|e| e.feasible && e.observation.as_ref().is_some_and(Observation::complete))
        .collect();
    complete
        .iter()
        .filter(|candidate| {
            let c = candidate.observation.as_ref().unwrap();
            !complete.iter().any(|other| {
                if std::ptr::eq(*candidate, other) {
                    return false;
                }
                let o = other.observation.as_ref().unwrap();
                let no_worse = o.latency_ms.unwrap() <= c.latency_ms.unwrap()
                    && o.throughput_items_per_second.unwrap()
                        >= c.throughput_items_per_second.unwrap()
                    && o.resource_units.unwrap() <= c.resource_units.unwrap();
                let better = o.latency_ms.unwrap() < c.latency_ms.unwrap()
                    || o.throughput_items_per_second.unwrap()
                        > c.throughput_items_per_second.unwrap()
                    || o.resource_units.unwrap() < c.resource_units.unwrap();
                no_worse && better
            })
        })
        .map(|e| (*e).clone())
        .collect()
}

fn rng_next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E3779B97F4A7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}
fn shuffled<T>(values: &mut [T], seed: u64) {
    let mut state = seed;
    for i in (1..values.len()).rev() {
        let j = (rng_next(&mut state) as usize) % (i + 1);
        values.swap(i, j);
    }
}

pub fn replay(
    workload: &Workload,
    limits: &HardwareLimits,
    candidates: &[CandidateConfig],
    observations: &[Observation],
    seed: u64,
    budget: usize,
) -> Result<ReplayReport, SearchError> {
    validate_inputs(workload, limits, candidates, observations)?;
    let measured = best_observations(observations);
    let feasible: Vec<_> = candidates
        .iter()
        .filter(|c| assess(c, limits).is_ok())
        .cloned()
        .collect();
    let mk_result =
        |policy: &str, configs: Vec<CandidateConfig>, evaluations: usize, budget: usize| {
            let mut ranking: Vec<_> = configs
                .iter()
                .map(|c| evaluate(c, limits, &measured))
                .collect();
            rank(&mut ranking);
            PolicyResult {
                policy: policy.into(),
                evaluations,
                budget,
                ranking,
            }
        };
    let exhaustive_configs = feasible.iter().take(budget).cloned().collect::<Vec<_>>();
    let exhaustive = mk_result(
        "exhaustive",
        exhaustive_configs.clone(),
        exhaustive_configs.len(),
        budget,
    );
    let mut random_configs = feasible.clone();
    shuffled(&mut random_configs, seed);
    random_configs.truncate(budget);
    let random = mk_result(
        "random",
        random_configs.clone(),
        random_configs.len(),
        budget,
    );
    let mut pool = feasible.clone();
    shuffled(&mut pool, seed);
    let mut selected = Vec::new();
    let mut spent = 0usize;
    let mut rung = 0u32;
    while !pool.is_empty() && spent < budget {
        let slots = budget - spent;
        let take = pool.len().min(slots.max(1));
        let batch = pool.drain(..take).collect::<Vec<_>>();
        spent += batch.len();
        let mut ranked = batch
            .into_iter()
            .map(|c| {
                let mut entry = evaluate(&c, limits, &measured);
                entry.observation = observations
                    .iter()
                    .filter(|o| o.config == c && o.complete() && o.rung >= rung)
                    .min_by(|a, b| {
                        a.rung
                            .cmp(&b.rung)
                            .then_with(|| a.latency_ms.unwrap().total_cmp(&b.latency_ms.unwrap()))
                    })
                    .cloned();
                entry
            })
            .collect::<Vec<_>>();
        rank(&mut ranked);
        if pool.is_empty() || spent >= budget {
            selected.extend(ranked);
            break;
        }
        let survivors = (ranked.len() / 2).max(1);
        selected.extend(ranked.iter().take(survivors).cloned());
        pool.truncate(pool.len().min(survivors));
        rung += 1;
    }
    rank(&mut selected);
    let successive_halving = PolicyResult {
        policy: "successive_halving".into(),
        evaluations: spent,
        budget,
        ranking: selected,
    };
    let mut all: Vec<_> = candidates
        .iter()
        .map(|c| evaluate(c, limits, &measured))
        .collect();
    rank(&mut all);
    let pareto = pareto_front(&all);
    Ok(ReplayReport {
        seed,
        exhaustive,
        random,
        successive_halving,
        pareto,
    })
}

pub fn synthetic() -> (
    Workload,
    HardwareLimits,
    Vec<CandidateConfig>,
    Vec<Observation>,
) {
    let workload = Workload {
        name: "synthetic-matmul".into(),
        elements: 1_000_000,
    };
    let limits = HardwareLimits {
        max_threads_per_block: 512,
        max_shared_memory_bytes: 48 * 1024,
        max_registers_per_block: 65_536,
    };
    let candidates = [32, 64, 128, 256, 512]
        .into_iter()
        .map(|threads| CandidateConfig {
            block_threads: threads,
            shared_memory_bytes: u64::from(threads) * 16,
            registers_per_thread: 32,
        })
        .collect::<Vec<_>>();
    let observations = candidates
        .iter()
        .enumerate()
        .map(|(i, config)| {
            let t = (i + 1) as f64;
            Observation {
                config: config.clone(),
                latency_ms: Some(10.0 / t),
                throughput_items_per_second: Some(100_000.0 * t),
                resource_units: Some(t),
                valid: true,
                rung: 0,
            }
        })
        .collect();
    (workload, limits, candidates, observations)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constraints_policies_and_pareto_are_deterministic_and_budgeted() {
        let (w, h, candidates, obs) = synthetic();
        let first = replay(&w, &h, &candidates, &obs, 42, 3).unwrap();
        let second = replay(&w, &h, &candidates, &obs, 42, 3).unwrap();
        assert_eq!(first, second);
        assert!(
            first.exhaustive.evaluations <= 3
                && first.random.evaluations <= 3
                && first.successive_halving.evaluations <= 3
        );
        let invalid = CandidateConfig {
            block_threads: 1024,
            shared_memory_bytes: 0,
            registers_per_thread: 1,
        };
        assert!(assess(&invalid, &h).is_err());
        assert_eq!(first.pareto.len(), 5);
    }
}
