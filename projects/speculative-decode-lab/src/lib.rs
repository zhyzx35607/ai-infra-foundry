use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub draft_length: usize,
    pub acceptance_probability: f64,
    pub verifier_batch_ms: f64,
    pub verifier_token_ms: f64,
    pub draft_token_ms: f64,
    pub sampling: SamplingMode,
    pub max_tokens: usize,
    pub seed: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SamplingMode {
    Greedy,
    Stochastic,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceStep {
    pub round: usize,
    pub proposed: usize,
    pub accepted: usize,
    pub emitted: usize,
    pub correction_tokens: usize,
    pub wasted_draft_tokens: usize,
    pub verifier_calls: usize,
    pub latency_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metrics {
    pub emitted_tokens: usize,
    pub accepted_prefixes: usize,
    /// Number of verification rounds that accepted at least one draft token.
    pub accepted_rounds: usize,
    /// Histogram indexed by accepted draft-prefix length. Index zero includes
    /// fully rejected batches.
    pub acceptance_depth: Vec<usize>,
    pub correction_tokens: usize,
    pub proposed_draft_tokens: usize,
    pub wasted_draft_tokens: usize,
    /// Draft positions evaluated by the target plus target-sampled corrections.
    pub target_tokens: usize,
    pub verifier_calls: usize,
    pub modeled_latency_ms: f64,
    pub baseline_latency_ms: f64,
    pub speedup: f64,
    pub trace: Vec<TraceStep>,
}

#[derive(Clone, Debug)]
pub struct AcceptanceTrace {
    pub probabilities: Vec<f64>,
}

impl AcceptanceTrace {
    pub fn constant(probability: f64) -> Self {
        Self {
            probabilities: vec![probability],
        }
    }

    fn probability(&self, index: usize) -> f64 {
        self.probabilities[index.min(self.probabilities.len() - 1)]
    }
}

#[derive(Clone, Debug)]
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
        (self.next() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
    }
}

fn validate(config: &Config, acceptance: &AcceptanceTrace) -> anyhow::Result<()> {
    anyhow::ensure!(config.draft_length > 0, "draft_length must be positive");
    anyhow::ensure!(config.max_tokens > 0, "max_tokens must be positive");
    anyhow::ensure!(
        !acceptance.probabilities.is_empty(),
        "acceptance distribution must not be empty"
    );
    for probability in &acceptance.probabilities {
        anyhow::ensure!(
            probability.is_finite() && (0.0..=1.0).contains(probability),
            "acceptance probabilities must be finite and in [0, 1]"
        );
    }
    for latency in [
        config.verifier_batch_ms,
        config.verifier_token_ms,
        config.draft_token_ms,
    ] {
        anyhow::ensure!(
            latency.is_finite() && latency >= 0.0,
            "latencies must be finite and non-negative"
        );
    }
    Ok(())
}

/// Simulate a single request. Each verification emits the accepted prefix and,
/// upon rejection, one target-sampled correction token.
pub fn simulate(config: &Config, acceptance: &AcceptanceTrace) -> anyhow::Result<Metrics> {
    validate(config, acceptance)?;
    let mut rng = Rng(config.seed);
    let mut emitted = 0usize;
    let mut accepted_prefixes = 0usize;
    let mut accepted_rounds = 0usize;
    let mut acceptance_depth = vec![0usize; config.draft_length + 1];
    let mut corrections = 0usize;
    let mut target_work = 0usize;
    let mut proposed_total = 0usize;
    let mut wasted = 0usize;
    let mut calls = 0usize;
    let mut latency = 0.0;
    let mut trace = Vec::new();

    while emitted < config.max_tokens {
        let proposed = config.draft_length.min(config.max_tokens - emitted);
        let mut accepted = 0usize;
        for index in 0..proposed {
            let probability = if config.draft_length == 1 {
                // A one-token window represents the sequential baseline: no
                // draft model or acceptance decision is involved.
                1.0
            } else {
                match config.sampling {
                    SamplingMode::Greedy | SamplingMode::Stochastic => {
                        acceptance.probability(index)
                    }
                }
            };
            if rng.unit() < probability {
                accepted += 1;
            } else {
                break;
            }
        }
        let correction_tokens = usize::from(accepted < proposed);
        if accepted > 0 {
            accepted_rounds += 1;
        }
        acceptance_depth[accepted] += 1;
        let round_emitted = (accepted + correction_tokens).min(config.max_tokens - emitted);
        let round_target_work = proposed + correction_tokens;
        let draft_work = if config.draft_length == 1 {
            0
        } else {
            proposed
        };
        let round_latency = draft_work as f64 * config.draft_token_ms
            + config.verifier_batch_ms
            + round_target_work as f64 * config.verifier_token_ms;
        emitted += round_emitted;
        accepted_prefixes += accepted;
        corrections += correction_tokens;
        target_work += round_target_work;
        proposed_total += proposed;
        wasted += proposed - accepted;
        calls += 1;
        latency += round_latency;
        trace.push(TraceStep {
            round: trace.len() + 1,
            proposed,
            accepted,
            emitted: round_emitted,
            correction_tokens,
            wasted_draft_tokens: proposed - accepted,
            verifier_calls: 1,
            latency_ms: round_latency,
        });
    }
    let baseline_latency =
        config.max_tokens as f64 * (config.verifier_batch_ms + config.verifier_token_ms);
    Ok(Metrics {
        emitted_tokens: emitted,
        accepted_prefixes,
        accepted_rounds,
        acceptance_depth,
        correction_tokens: corrections,
        proposed_draft_tokens: proposed_total,
        wasted_draft_tokens: wasted,
        target_tokens: target_work,
        verifier_calls: calls,
        modeled_latency_ms: latency,
        baseline_latency_ms: baseline_latency,
        speedup: if latency == 0.0 {
            0.0
        } else {
            baseline_latency / latency
        },
        trace,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            draft_length: 3,
            acceptance_probability: 1.0,
            verifier_batch_ms: 2.0,
            verifier_token_ms: 1.0,
            draft_token_ms: 0.1,
            sampling: SamplingMode::Greedy,
            max_tokens: 8,
            seed: 7,
        }
    }

    #[test]
    fn deterministic_and_accounting_invariants_hold() {
        let cfg = config();
        let acceptance = AcceptanceTrace::constant(0.0);
        let first = simulate(&cfg, &acceptance).unwrap();
        let second = simulate(&cfg, &acceptance).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert_eq!(first.emitted_tokens, 8);
        assert_eq!(first.accepted_prefixes + first.correction_tokens, 8);
        assert_eq!(
            first.proposed_draft_tokens,
            first.accepted_prefixes + first.wasted_draft_tokens
        );
        assert_eq!(first.correction_tokens, first.verifier_calls);
    }

    #[test]
    fn full_acceptance_and_rejection_have_expected_work() {
        let mut cfg = config();
        cfg.max_tokens = 6;
        let full = simulate(&cfg, &AcceptanceTrace::constant(1.0)).unwrap();
        assert_eq!(full.accepted_prefixes, 6);
        assert_eq!(full.correction_tokens, 0);
        let rejected = simulate(&cfg, &AcceptanceTrace::constant(0.0)).unwrap();
        assert_eq!(rejected.accepted_prefixes, 0);
        assert_eq!(rejected.correction_tokens, 6);
        assert_eq!(rejected.acceptance_depth[0], rejected.verifier_calls);
        assert_eq!(
            full.acceptance_depth.iter().sum::<usize>(),
            full.verifier_calls
        );
        assert_eq!(full.accepted_rounds, full.verifier_calls);
    }

    #[test]
    fn one_token_window_is_the_sequential_baseline() {
        let mut cfg = config();
        cfg.draft_length = 1;
        cfg.max_tokens = 4;
        let metrics = simulate(&cfg, &AcceptanceTrace::constant(0.0)).unwrap();

        assert_eq!(metrics.emitted_tokens, 4);
        assert_eq!(metrics.accepted_prefixes, 4);
        assert_eq!(metrics.correction_tokens, 0);
        assert_eq!(metrics.wasted_draft_tokens, 0);
        assert_eq!(metrics.modeled_latency_ms, metrics.baseline_latency_ms);
    }

    #[test]
    fn invalid_acceptance_values_are_rejected() {
        let error = simulate(&config(), &AcceptanceTrace::constant(f64::NAN)).unwrap_err();
        assert!(error.to_string().contains("finite and in [0, 1]"));
    }
}
