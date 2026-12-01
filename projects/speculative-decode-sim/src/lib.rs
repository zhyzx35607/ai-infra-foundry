use serde::{Deserialize, Serialize};
use std::{error::Error, fmt};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CostModel {
    pub target_token_latency_ms: f64,
    pub draft_token_latency_ms: f64,
    pub verifier_fixed_latency_ms: f64,
    pub verifier_token_latency_ms: f64,
    pub max_verifier_batch_size: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub version: u32,
    pub tokens: usize,
    pub seed: u64,
    #[serde(default = "default_replicates")]
    pub replicates: usize,
    pub model: CostModel,
    pub strategies: Vec<Strategy>,
}

fn default_replicates() -> usize {
    100
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Strategy {
    pub draft_length: usize,
    /// Independent per-proposal acceptance probability.
    pub acceptance_probability: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelError(String);
impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl Error for ModelError {}

impl CostModel {
    pub fn validate(self) -> Result<Self, ModelError> {
        let latencies = [
            self.target_token_latency_ms,
            self.draft_token_latency_ms,
            self.verifier_fixed_latency_ms,
            self.verifier_token_latency_ms,
        ];
        if latencies.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(ModelError(
                "latencies must be finite and non-negative".into(),
            ));
        }
        if self.target_token_latency_ms <= 0.0 {
            return Err(ModelError("target token latency must be positive".into()));
        }
        if self.max_verifier_batch_size == 0 {
            return Err(ModelError(
                "maximum verifier batch size must be positive".into(),
            ));
        }
        Ok(self)
    }
}

impl Strategy {
    pub fn validate(self, model: CostModel) -> Result<Self, ModelError> {
        if self.draft_length == 0 || self.draft_length >= model.max_verifier_batch_size {
            return Err(ModelError("draft length must be positive and leave room for the target bonus token in verifier capacity".into()));
        }
        if !self.acceptance_probability.is_finite()
            || !(0.0..=1.0).contains(&self.acceptance_probability)
        {
            return Err(ModelError(
                "acceptance probability must be between zero and one".into(),
            ));
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct RoundOutcome {
    pub accepted_draft_tokens: usize,
    pub rejection_position: Option<usize>,
    pub emitted_tokens: usize,
    pub verifier_batch_size: usize,
    pub latency_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct StrategyResult {
    pub draft_length: usize,
    pub acceptance_probability: f64,
    pub tokens_per_second: f64,
    pub speedup: f64,
    pub mean_acceptance: f64,
    pub acceptance_distribution: Vec<u64>,
    pub ci95_tokens_per_second: [f64; 2],
    pub simulated_tokens: usize,
    pub simulated_latency_ms: f64,
    pub target_verifier_tokens: u64,
    pub target_correction_tokens: u64,
    pub draft_tokens_proposed: u64,
    pub discarded_draft_tokens: u64,
    pub draft_overhead_ms: f64,
    pub rounds: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulationResult {
    pub seed: u64,
    pub workload_tokens: usize,
    pub model: CostModel,
    pub ordinary: OrdinaryResult,
    pub strategies: Vec<StrategyResult>,
}
#[derive(Debug, Clone, Serialize)]
pub struct OrdinaryResult {
    pub simulated_tokens_per_second: f64,
    pub analytical_tokens_per_second: f64,
    pub simulated_latency_ms: f64,
    pub analytical_latency_ms: f64,
}

#[derive(Debug, Clone, Copy)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut v = self.0;
        v = (v ^ (v >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        v = (v ^ (v >> 27)).wrapping_mul(0x94d049bb133111eb);
        v ^ (v >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }
}
pub trait RandomSource {
    fn unit(&mut self) -> f64;
}
impl RandomSource for Rng {
    fn unit(&mut self) -> f64 {
        Rng::unit(self)
    }
}

pub fn simulate_round(
    model: CostModel,
    strategy: Strategy,
    rng: &mut impl RandomSource,
) -> RoundOutcome {
    let accepted = (0..strategy.draft_length)
        .take_while(|_| rng.unit() < strategy.acceptance_probability)
        .count();
    let rejected = accepted < strategy.draft_length;
    let batch = strategy.draft_length + usize::from(rejected);
    let latency = strategy.draft_length as f64 * model.draft_token_latency_ms
        + model.verifier_fixed_latency_ms
        + batch as f64 * model.verifier_token_latency_ms
        + usize::from(rejected) as f64 * model.target_token_latency_ms;
    RoundOutcome {
        accepted_draft_tokens: accepted,
        rejection_position: rejected.then_some(accepted + 1),
        emitted_tokens: accepted + 1,
        verifier_batch_size: batch,
        latency_ms: latency,
    }
}

pub fn simulate(
    model: CostModel,
    strategies: &[Strategy],
    tokens: usize,
    seed: u64,
    replicates: usize,
) -> Result<SimulationResult, ModelError> {
    let model = model.validate()?;
    if tokens == 0 || replicates < 2 {
        return Err(ModelError(
            "workload must contain tokens and at least two replicates are required".into(),
        ));
    }
    if tokens > 10_000_000 || replicates > 10_000 {
        return Err(ModelError(
            "tokens must be at most 10000000 and replicates at most 10000".into(),
        ));
    }
    let strategies = strategies
        .iter()
        .copied()
        .map(|s| s.validate(model))
        .collect::<Result<Vec<_>, _>>()?;
    if strategies.is_empty() {
        return Err(ModelError("at least one strategy is required".into()));
    }
    if strategies.len() > 100 {
        return Err(ModelError("at most 100 strategies are supported".into()));
    }
    let baseline_latency = tokens as f64 * model.target_token_latency_ms;
    let ordinary = OrdinaryResult {
        simulated_tokens_per_second: tokens as f64 / (baseline_latency / 1000.0),
        analytical_tokens_per_second: 1000.0 / model.target_token_latency_ms,
        simulated_latency_ms: baseline_latency,
        analytical_latency_ms: baseline_latency,
    };
    let mut results = Vec::new();
    for strategy in strategies {
        let mut counts = vec![0_u64; strategy.draft_length + 1];
        let mut rates = Vec::with_capacity(replicates);
        let (
            mut elapsed_total,
            mut emitted_total,
            mut verifier_tokens,
            mut correction_tokens,
            mut proposed,
            mut accepted_total,
            mut rounds_total,
        ) = (0.0, 0usize, 0u64, 0u64, 0u64, 0u64, 0u64);
        for rep in 0..replicates {
            let mut rng = Rng(seed
                ^ ((rep as u64 + 1).wrapping_mul(0xd6e8feb86659fd93))
                ^ ((strategy.draft_length as u64) << 32)
                ^ strategy.acceptance_probability.to_bits());
            let (mut emitted, mut elapsed) = (0usize, 0.0);
            while emitted < tokens {
                let outcome = simulate_round(model, strategy, &mut rng);
                counts[outcome.accepted_draft_tokens] += 1;
                rounds_total += 1;
                proposed += strategy.draft_length as u64;
                accepted_total += outcome.accepted_draft_tokens as u64;
                verifier_tokens += outcome.verifier_batch_size as u64;
                correction_tokens += u64::from(outcome.rejection_position.is_some());
                let committed = outcome.emitted_tokens.min(tokens - emitted);
                emitted += committed;
                elapsed += outcome.latency_ms;
            }
            rates.push(emitted as f64 / (elapsed / 1000.0));
            elapsed_total += elapsed;
            emitted_total += emitted;
        }
        rates.sort_by(f64::total_cmp);
        let mean_rate = rates.iter().sum::<f64>() / replicates as f64;
        let variance =
            rates.iter().map(|v| (v - mean_rate).powi(2)).sum::<f64>() / (replicates - 1) as f64;
        let margin = 1.96 * (variance / replicates as f64).sqrt();
        let mean_acceptance = counts
            .iter()
            .enumerate()
            .map(|(n, c)| n as f64 * *c as f64)
            .sum::<f64>()
            / rounds_total as f64;
        results.push(StrategyResult {
            draft_length: strategy.draft_length,
            acceptance_probability: strategy.acceptance_probability,
            tokens_per_second: emitted_total as f64 / (elapsed_total / 1000.0),
            speedup: (emitted_total as f64 / (elapsed_total / 1000.0))
                / ordinary.analytical_tokens_per_second,
            mean_acceptance,
            acceptance_distribution: counts,
            ci95_tokens_per_second: [mean_rate - margin, mean_rate + margin],
            simulated_tokens: emitted_total,
            simulated_latency_ms: elapsed_total,
            target_verifier_tokens: verifier_tokens,
            target_correction_tokens: correction_tokens,
            draft_tokens_proposed: proposed,
            discarded_draft_tokens: proposed - accepted_total,
            draft_overhead_ms: proposed as f64 * model.draft_token_latency_ms,
            rounds: rounds_total,
        });
    }
    Ok(SimulationResult {
        seed,
        workload_tokens: tokens,
        model,
        ordinary,
        strategies: results,
    })
}

pub fn simulate_workload(workload: Workload) -> Result<SimulationResult, ModelError> {
    if workload.version != 1 {
        return Err(ModelError(
            "unsupported workload version (expected 1)".into(),
        ));
    }
    simulate(
        workload.model,
        &workload.strategies,
        workload.tokens,
        workload.seed,
        workload.replicates,
    )
}

pub fn builtin_workload() -> (CostModel, Vec<Strategy>, usize, u64, usize) {
    (
        CostModel {
            target_token_latency_ms: 20.0,
            draft_token_latency_ms: 4.0,
            verifier_fixed_latency_ms: 8.0,
            verifier_token_latency_ms: 2.5,
            max_verifier_batch_size: 12,
        },
        vec![
            Strategy {
                draft_length: 2,
                acceptance_probability: 0.75,
            },
            Strategy {
                draft_length: 4,
                acceptance_probability: 0.75,
            },
            Strategy {
                draft_length: 6,
                acceptance_probability: 0.75,
            },
            Strategy {
                draft_length: 4,
                acceptance_probability: 0.9,
            },
        ],
        10_000,
        57,
        100,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seeded_results_repeat_and_work_counts_reconcile() {
        let (model, strategies, tokens, seed, reps) = builtin_workload();
        let a = simulate(model, &strategies, tokens, seed, reps).unwrap();
        let b = simulate(model, &strategies, tokens, seed, reps).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        for s in a.strategies {
            assert_eq!(s.simulated_tokens, tokens * reps);
            assert_eq!(s.acceptance_distribution.iter().sum::<u64>(), s.rounds);
            assert_eq!(s.draft_tokens_proposed, s.rounds * s.draft_length as u64);
            assert_eq!(
                s.target_verifier_tokens,
                s.acceptance_distribution
                    .iter()
                    .enumerate()
                    .map(|(n, c)| (s.draft_length + usize::from(n < s.draft_length)) as u64 * c)
                    .sum::<u64>()
            );
        }
    }
    #[test]
    fn acceptance_limits_have_correct_emission_and_work() {
        let (model, _, _, _, _) = builtin_workload();
        let mut zero = Rng(4);
        let out = simulate_round(
            model,
            Strategy {
                draft_length: 3,
                acceptance_probability: 0.0,
            },
            &mut zero,
        );
        assert_eq!(
            (
                out.accepted_draft_tokens,
                out.emitted_tokens,
                out.verifier_batch_size
            ),
            (0, 1, 4)
        );
        let mut full = Rng(4);
        let out = simulate_round(
            model,
            Strategy {
                draft_length: 3,
                acceptance_probability: 1.0,
            },
            &mut full,
        );
        assert_eq!(
            (
                out.accepted_draft_tokens,
                out.emitted_tokens,
                out.verifier_batch_size
            ),
            (3, 4, 3)
        );
    }
}
