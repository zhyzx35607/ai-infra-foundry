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
    pub wasted_draft_tokens: usize,
    pub verifier_calls: usize,
    pub latency_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metrics {
    pub emitted_tokens: usize,
    pub accepted_prefixes: usize,
    pub wasted_draft_tokens: usize,
    pub verifier_calls: usize,
    pub modeled_latency_ms: f64,
    pub baseline_latency_ms: f64,
    pub speedup: f64,
    pub trace: Vec<TraceStep>,
}

#[derive(Clone, Debug)]
pub struct AcceptanceTrace {
    /// Probability of accepting each successive proposal. Values repeat the last
    /// element when a round is longer than the supplied distribution.
    pub probabilities: Vec<f64>,
}

impl AcceptanceTrace {
    pub fn constant(probability: f64) -> Self {
        Self { probabilities: vec![probability] }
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
    anyhow::ensure!(!acceptance.probabilities.is_empty(), "acceptance distribution must not be empty");
    for probability in &acceptance.probabilities {
        anyhow::ensure!(probability.is_finite() && (0.0..=1.0).contains(probability), "acceptance probabilities must be finite and in [0, 1]");
    }
    for latency in [config.verifier_batch_ms, config.verifier_token_ms, config.draft_token_ms] {
        anyhow::ensure!(latency.is_finite() && latency >= 0.0, "latencies must be finite and non-negative");
    }
    Ok(())
}

/// Simulate deterministic rounds. Random decisions are reproducible for a given seed.
pub fn simulate(config: &Config, acceptance: &AcceptanceTrace) -> anyhow::Result<Metrics> {
    validate(config, acceptance)?;
    let mut rng = Rng(config.seed);
    let mut emitted = 0usize;
    let mut accepted_prefixes = 0usize;
    let mut wasted = 0usize;
    let mut calls = 0usize;
    let mut latency = 0.0;
    let mut trace = Vec::new();

    while emitted < config.max_tokens {
        let proposed = config.draft_length.min(config.max_tokens - emitted);
        let mut accepted = 0usize;
        for index in 0..proposed {
            let probability = match config.sampling {
                SamplingMode::Greedy | SamplingMode::Stochastic => acceptance.probability(index),
            };
            if rng.unit() < probability {
                accepted += 1;
            } else {
                break;
            }
        }
        // The verifier emits the accepted prefix plus one correction token after
        // rejection, or the whole proposal when every draft token is accepted.
        let round_emitted = (accepted + usize::from(accepted < proposed)).min(config.max_tokens - emitted);
        let round_latency = proposed as f64 * config.draft_token_ms
            + config.verifier_batch_ms
            + round_emitted as f64 * config.verifier_token_ms;
        emitted += round_emitted;
        accepted_prefixes += accepted;
        wasted += proposed - accepted;
        calls += 1;
        latency += round_latency;
        trace.push(TraceStep {
            round: trace.len() + 1,
            proposed,
            accepted,
            emitted: round_emitted,
            wasted_draft_tokens: proposed - accepted,
            verifier_calls: 1,
            latency_ms: round_latency,
        });
    }
    let baseline_latency = config.max_tokens as f64 * (config.verifier_token_ms + config.verifier_batch_ms);
    Ok(Metrics {
        emitted_tokens: emitted,
        accepted_prefixes,
        wasted_draft_tokens: wasted,
        verifier_calls: calls,
        modeled_latency_ms: latency,
        baseline_latency_ms: baseline_latency,
        speedup: baseline_latency / latency,
        trace,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config { draft_length: 3, acceptance_probability: 1.0, verifier_batch_ms: 2.0, verifier_token_ms: 1.0, draft_token_ms: 0.1, sampling: SamplingMode::Greedy, max_tokens: 8, seed: 7 }
    }

    #[test]
    fn full_acceptance_and_fixed_seed_are_reproducible() {
        let acceptance = AcceptanceTrace::constant(1.0);
        let first = simulate(&config(), &acceptance).unwrap();
        let second = simulate(&config(), &acceptance).unwrap();
        assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
        assert_eq!(first.emitted_tokens, 8);
        assert_eq!(first.accepted_prefixes, 8);
    }

    #[test]
    fn rejection_emits_correction_and_counts_waste() {
        let mut cfg = config();
        cfg.max_tokens = 1;
        let metrics = simulate(&cfg, &AcceptanceTrace::constant(0.0)).unwrap();
        assert_eq!(metrics.emitted_tokens, 1);
        assert_eq!(metrics.accepted_prefixes, 0);
        assert_eq!(metrics.wasted_draft_tokens, 1);
    }
}
