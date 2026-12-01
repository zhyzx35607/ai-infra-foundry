use serde::Serialize;
use std::error::Error;
use std::fmt;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct CostModel {
    pub target_token_latency_ms: f64,
    pub draft_token_latency_ms: f64,
    pub verifier_fixed_latency_ms: f64,
    pub verifier_token_latency_ms: f64,
    pub max_verifier_batch_size: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelError(String);

impl fmt::Display for ModelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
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
        if latencies
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
        {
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

    pub fn ordinary_latency_ms(self, tokens: usize) -> f64 {
        tokens as f64 * self.target_token_latency_ms
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Strategy {
    pub draft_length: usize,
    pub acceptance_probability: f64,
}

impl Strategy {
    pub fn validate(self, model: CostModel) -> Result<Self, ModelError> {
        if self.draft_length == 0 || self.draft_length > model.max_verifier_batch_size {
            return Err(ModelError(
                "draft length must be within verifier batch capacity".into(),
            ));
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
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
        value ^ (value >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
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
    let emitted = accepted + usize::from(rejected) + usize::from(!rejected);
    let verifier_batch_size = strategy.draft_length + usize::from(rejected);
    let latency = strategy.draft_length as f64 * model.draft_token_latency_ms
        + model.verifier_fixed_latency_ms
        + verifier_batch_size as f64 * model.verifier_token_latency_ms
        + usize::from(rejected) as f64 * model.target_token_latency_ms;
    RoundOutcome {
        accepted_draft_tokens: accepted,
        rejection_position: rejected.then_some(accepted + 1),
        emitted_tokens: emitted,
        verifier_batch_size,
        latency_ms: latency,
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
    let strategies = strategies
        .iter()
        .copied()
        .map(|strategy| strategy.validate(model))
        .collect::<Result<Vec<_>, _>>()?;
    let ordinary_latency = model.ordinary_latency_ms(tokens);
    let ordinary = OrdinaryResult {
        simulated_tokens_per_second: tokens as f64 / (ordinary_latency / 1000.0),
        analytical_tokens_per_second: 1000.0 / model.target_token_latency_ms,
        simulated_latency_ms: ordinary_latency,
        analytical_latency_ms: ordinary_latency,
    };
    let results = strategies
        .iter()
        .map(|strategy| {
            let mut all_counts = vec![0_u64; strategy.draft_length + 1];
            let mut replicate_rates = Vec::with_capacity(replicates);
            let mut total_elapsed = 0.0;
            let mut total_emitted = 0;
            for replicate in 0..replicates {
                let mut rng = Rng(seed
                    ^ ((replicate as u64 + 1).wrapping_mul(0xd6e8feb86659fd93))
                    ^ ((strategy.draft_length as u64) << 32)
                    ^ strategy.acceptance_probability.to_bits());
                let mut emitted = 0;
                let mut elapsed = 0.0;
                while emitted < tokens {
                    let outcome = simulate_round(model, *strategy, &mut rng);
                    all_counts[outcome.accepted_draft_tokens] += 1;
                    let round_tokens = outcome.emitted_tokens.min(tokens - emitted);
                    elapsed += outcome.latency_ms;
                    emitted += round_tokens;
                }
                replicate_rates.push(emitted as f64 / (elapsed / 1000.0));
                total_elapsed += elapsed;
                total_emitted += emitted;
            }
            replicate_rates.sort_by(f64::total_cmp);
            let mean = replicate_rates.iter().sum::<f64>() / replicates as f64;
            let variance = replicate_rates
                .iter()
                .map(|rate| (rate - mean).powi(2))
                .sum::<f64>()
                / (replicates - 1) as f64;
            let margin = 1.96 * (variance / replicates as f64).sqrt();
            let rounds = all_counts.iter().sum::<u64>() as f64;
            StrategyResult {
                draft_length: strategy.draft_length,
                acceptance_probability: strategy.acceptance_probability,
                tokens_per_second: total_emitted as f64 / (total_elapsed / 1000.0),
                speedup: (total_emitted as f64 / (total_elapsed / 1000.0))
                    / ordinary.analytical_tokens_per_second,
                mean_acceptance: all_counts
                    .iter()
                    .enumerate()
                    .map(|(accepted, count)| accepted as f64 * *count as f64)
                    .sum::<f64>()
                    / rounds,
                acceptance_distribution: all_counts,
                ci95_tokens_per_second: [mean - margin, mean + margin],
                simulated_tokens: total_emitted,
                simulated_latency_ms: total_elapsed,
            }
        })
        .collect();
    Ok(SimulationResult {
        seed,
        workload_tokens: tokens,
        model,
        ordinary,
        strategies: results,
    })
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
    fn seeded_simulation_is_repeatable_and_baseline_is_analytic() {
        let (model, strategies, tokens, seed, reps) = builtin_workload();
        let first = simulate(model, &strategies, tokens, seed, reps).unwrap();
        let second = simulate(model, &strategies, tokens, seed, reps).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert_eq!(
            first.ordinary.simulated_tokens_per_second,
            first.ordinary.analytical_tokens_per_second
        );
        assert_eq!(
            first.ordinary.simulated_latency_ms,
            first.ordinary.analytical_latency_ms
        );
        assert!(first.strategies.iter().all(|result| result
            .acceptance_distribution
            .iter()
            .sum::<u64>()
            > 0));
    }

    #[test]
    fn validates_cost_and_strategy_inputs() {
        let (mut model, _, _, _, _) = builtin_workload();
        model.target_token_latency_ms = f64::NAN;
        assert!(model.validate().is_err());
        let (model, _, _, _, _) = builtin_workload();
        assert!(Strategy {
            draft_length: 13,
            acceptance_probability: 0.5
        }
        .validate(model)
        .is_err());
        assert!(Strategy {
            draft_length: 2,
            acceptance_probability: 1.1
        }
        .validate(model)
        .is_err());
    }
}
