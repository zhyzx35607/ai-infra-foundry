use serde::{Deserialize, Serialize};

const MAX_REQUESTS: usize = 100_000;
const MAX_OUTPUT_TOKENS: usize = 100_000;
const MAX_DRAFT_LENGTH: usize = 10_000;
const MAX_BATCH_SIZE: usize = 1_000_000;
const MAX_TOTAL_OUTPUT_TOKENS: usize = 10_000_000;
const MAX_PROPOSED_POSITIONS: usize = 100_000_000;
const MIN_OPERATION_COST_US: f64 = 0.000000001;
const MAX_PER_TOKEN_COST_US: f64 = 1_000_000_000.0;

/// Per-request workload and hardware parameters. All costs are microseconds per token.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub seed: u64,
    pub requests: usize,
    pub output_tokens: usize,
    pub draft_length: usize,
    pub batch_size: usize,
    pub acceptance_probability: f64,
    /// Optional independent Bernoulli acceptance probability for each draft position.
    pub acceptance_distribution: Vec<f64>,
    pub draft_compute_us: f64,
    pub draft_memory_us: f64,
    pub verifier_compute_us: f64,
    pub verifier_memory_us: f64,
    pub recovery_compute_us: f64,
    pub recovery_memory_us: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            seed: 1,
            requests: 128,
            output_tokens: 128,
            draft_length: 5,
            batch_size: 8,
            acceptance_probability: 0.8,
            acceptance_distribution: vec![],
            draft_compute_us: 8.0,
            draft_memory_us: 4.0,
            verifier_compute_us: 12.0,
            verifier_memory_us: 5.0,
            recovery_compute_us: 10.0,
            recovery_memory_us: 4.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metrics {
    pub requests: usize,
    pub generated_tokens: usize,
    pub latency_p50_us: f64,
    pub latency_p95_us: f64,
    pub latency_p99_us: f64,
    pub tokens_per_second: f64,
    /// Number of verifier invocations, each scoring one draft batch.
    pub target_calls: usize,
    /// Number of target positions scored, including one next-token position per verification.
    pub verifier_tokens: usize,
    pub draft_tokens: usize,
    pub accepted_draft_tokens: usize,
    pub draft_waste_tokens: usize,
    pub recovered_tokens: usize,
    pub elapsed_us: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResultSet {
    pub schema_version: u32,
    pub seed: u64,
    pub config: Config,
    pub baseline: Metrics,
    pub speculative: Metrics,
    pub speedup: f64,
}

#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

fn percentile(values: &[f64], p: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[(sorted.len() as f64 * p).ceil() as usize - 1]
}

fn checked(c: &Config) -> Result<(), String> {
    if c.requests == 0 || c.output_tokens == 0 || c.draft_length == 0 || c.batch_size == 0 {
        return Err(
            "requests, output_tokens, draft_length, and batch_size must be positive".into(),
        );
    }
    if c.requests > MAX_REQUESTS
        || c.output_tokens > MAX_OUTPUT_TOKENS
        || c.draft_length > MAX_DRAFT_LENGTH
        || c.batch_size > MAX_BATCH_SIZE
    {
        return Err(
            "requests, output_tokens, draft_length, or batch_size exceeds the supported bound"
                .into(),
        );
    }
    let total = c
        .requests
        .checked_mul(c.output_tokens)
        .ok_or("request token count overflows")?;
    if total > MAX_TOTAL_OUTPUT_TOKENS {
        return Err("total generated token count exceeds the supported bound of 10000000".into());
    }
    let proposal_bound = total
        .checked_mul(c.draft_length.min(c.output_tokens))
        .ok_or("maximum proposed-position count overflows")?;
    if proposal_bound > MAX_PROPOSED_POSITIONS {
        return Err(
            "maximum proposed-position count exceeds the supported bound of 100000000".into(),
        );
    }
    if !c.acceptance_probability.is_finite() || !(0.0..=1.0).contains(&c.acceptance_probability) {
        return Err("acceptance_probability must be between zero and one".into());
    }
    if !c.acceptance_distribution.is_empty() {
        if c.acceptance_distribution.len() != c.draft_length {
            return Err(
                "acceptance_distribution must contain one probability per draft position".into(),
            );
        }
        if c.acceptance_distribution
            .iter()
            .any(|p| !p.is_finite() || !(0.0..=1.0).contains(p))
        {
            return Err(
                "acceptance_distribution probabilities must be between zero and one".into(),
            );
        }
    }
    let costs = [
        c.draft_compute_us,
        c.draft_memory_us,
        c.verifier_compute_us,
        c.verifier_memory_us,
        c.recovery_compute_us,
        c.recovery_memory_us,
    ];
    if costs
        .iter()
        .any(|x| !x.is_finite() || *x < 0.0 || *x > MAX_PER_TOKEN_COST_US)
    {
        return Err(
            "cost parameters must be finite and between zero and 1000000000 microseconds per token"
                .into(),
        );
    }
    let combined = [
        c.draft_compute_us + c.draft_memory_us,
        c.verifier_compute_us + c.verifier_memory_us,
        c.recovery_compute_us + c.recovery_memory_us,
    ];
    if combined
        .iter()
        .any(|x| !x.is_finite() || *x < MIN_OPERATION_COST_US)
    {
        return Err(
            "each operation's combined compute and memory cost must be at least 0.000000001 microseconds".into(),
        );
    }
    Ok(())
}

fn metrics(
    requests: usize,
    generated: usize,
    latencies: &[f64],
    elapsed: f64,
    counters: Counters,
) -> Metrics {
    Metrics {
        requests,
        generated_tokens: generated,
        latency_p50_us: percentile(latencies, 0.50),
        latency_p95_us: percentile(latencies, 0.95),
        latency_p99_us: percentile(latencies, 0.99),
        tokens_per_second: generated as f64 * 1_000_000.0 / elapsed,
        target_calls: counters.target_calls,
        verifier_tokens: counters.verifier_tokens,
        draft_tokens: counters.draft_tokens,
        accepted_draft_tokens: counters.accepted_draft_tokens,
        draft_waste_tokens: counters.draft_waste_tokens,
        recovered_tokens: counters.recovered_tokens,
        elapsed_us: elapsed,
    }
}

#[derive(Default)]
struct Counters {
    target_calls: usize,
    verifier_tokens: usize,
    draft_tokens: usize,
    accepted_draft_tokens: usize,
    draft_waste_tokens: usize,
    recovered_tokens: usize,
}

/// Simulates independent Bernoulli acceptance draws in draft order. Verification
/// scores the proposed positions and one next-token position. Draws stop on the
/// first rejection, which emits one recovery token instead of the next-token bonus.
pub fn simulate(c: &Config) -> Result<ResultSet, String> {
    checked(c)?;
    let mut rng = Rng(if c.seed == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        c.seed
    });
    let root_batch = (c.batch_size as f64).sqrt();
    let draft = c.draft_compute_us + c.draft_memory_us;
    let verify = c.verifier_compute_us + c.verifier_memory_us;
    let recovery = c.recovery_compute_us + c.recovery_memory_us;
    let total = c.requests * c.output_tokens;
    let base_latency = c.output_tokens as f64 * verify / root_batch;
    let base_elapsed = base_latency;
    let base_latencies = vec![base_latency; c.requests];
    let baseline = metrics(
        c.requests,
        total,
        &base_latencies,
        base_elapsed,
        Counters {
            target_calls: total,
            verifier_tokens: total,
            ..Counters::default()
        },
    );
    let mut latencies = Vec::with_capacity(c.requests);
    let mut counters = Counters::default();
    let mut elapsed: f64 = 0.0;
    for _ in 0..c.requests {
        let (mut made, mut time) = (0usize, 0.0);
        while made < c.output_tokens {
            let n = c.draft_length.min(c.output_tokens - made);
            counters.draft_tokens += n;
            time += n as f64 * draft;
            let mut accepted = 0;
            for i in 0..n {
                let p = c
                    .acceptance_distribution
                    .get(i)
                    .copied()
                    .unwrap_or(c.acceptance_probability);
                if rng.unit() < p {
                    accepted += 1;
                } else {
                    break;
                }
            }
            counters.target_calls += 1;
            counters.verifier_tokens += n + 1;
            counters.accepted_draft_tokens += accepted;
            time += (n + 1) as f64 * verify / root_batch;
            if accepted < n {
                counters.recovered_tokens += 1;
                time += recovery;
            }
            let emitted = if accepted == n { n + 1 } else { accepted + 1 };
            made = (made + emitted).min(c.output_tokens);
        }
        elapsed = elapsed.max(time);
        latencies.push(time);
    }
    counters.draft_waste_tokens = counters.draft_tokens - counters.accepted_draft_tokens;
    let speculative = metrics(c.requests, total, &latencies, elapsed, counters);
    let speedup = if elapsed == 0.0 {
        1.0
    } else {
        base_elapsed / elapsed
    };
    Ok(ResultSet {
        schema_version: 1,
        seed: c.seed,
        config: c.clone(),
        baseline,
        speculative,
        speedup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_seed_and_hand_computed_all_accept_case() {
        let c = Config {
            seed: 7,
            requests: 1,
            output_tokens: 4,
            draft_length: 2,
            batch_size: 1,
            acceptance_probability: 1.0,
            draft_compute_us: 1.0,
            draft_memory_us: 0.0,
            verifier_compute_us: 2.0,
            verifier_memory_us: 0.0,
            recovery_compute_us: 1.0,
            recovery_memory_us: 0.0,
            ..Config::default()
        };
        let a = simulate(&c).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&simulate(&c).unwrap()).unwrap()
        );
        assert_eq!(
            (
                a.speculative.accepted_draft_tokens,
                a.speculative.draft_waste_tokens
            ),
            (3, 0)
        );
        assert_eq!(
            (a.speculative.target_calls, a.speculative.verifier_tokens),
            (2, 5)
        );
        assert_eq!(a.speculative.latency_p50_us, 13.0); // (2 draft + 3 verifier) + (1 draft + 2 verifier)
        assert_eq!(a.speculative.elapsed_us, 13.0);
    }

    #[test]
    fn rejects_probability_and_unbounded_inputs() {
        for p in [-0.01, 1.01, f64::NAN] {
            assert!(simulate(&Config {
                acceptance_probability: p,
                ..Config::default()
            })
            .is_err());
        }
        assert!(simulate(&Config {
            acceptance_distribution: vec![0.5],
            ..Config::default()
        })
        .is_err());
        assert!(simulate(&Config {
            acceptance_distribution: vec![0.5, 1.01, 0.5, 0.5, 0.5],
            ..Config::default()
        })
        .is_err());
        assert!(simulate(&Config {
            requests: usize::MAX,
            ..Config::default()
        })
        .is_err());
        assert!(simulate(&Config {
            draft_compute_us: MAX_PER_TOKEN_COST_US * 2.0,
            ..Config::default()
        })
        .is_err());
    }

    #[test]
    fn rejection_case_counts_discarded_proposals_and_recovery_cost() {
        let c = Config {
            requests: 1,
            output_tokens: 4,
            draft_length: 2,
            batch_size: 1,
            acceptance_probability: 0.0,
            draft_compute_us: 1.0,
            draft_memory_us: 0.0,
            verifier_compute_us: 2.0,
            verifier_memory_us: 0.0,
            recovery_compute_us: 1.0,
            recovery_memory_us: 0.0,
            ..Config::default()
        };
        let result = simulate(&c).unwrap();
        assert_eq!(result.speculative.generated_tokens, 4);
        assert_eq!(result.speculative.target_calls, 4);
        assert_eq!(result.speculative.verifier_tokens, 11);
        assert_eq!(result.speculative.draft_tokens, 7);
        assert_eq!(result.speculative.accepted_draft_tokens, 0);
        assert_eq!(result.speculative.draft_waste_tokens, 7);
        assert_eq!(result.speculative.recovered_tokens, 4);
        assert_eq!(result.speculative.latency_p50_us, 33.0);
    }

    #[test]
    fn per_position_distribution_accepts_prefix_then_recovers() {
        let c = Config {
            requests: 1,
            output_tokens: 4,
            draft_length: 2,
            batch_size: 1,
            acceptance_distribution: vec![1.0, 0.0],
            draft_compute_us: 1.0,
            draft_memory_us: 0.0,
            verifier_compute_us: 2.0,
            verifier_memory_us: 0.0,
            recovery_compute_us: 1.0,
            recovery_memory_us: 0.0,
            ..Config::default()
        };
        let result = simulate(&c).unwrap();
        assert_eq!(result.speculative.target_calls, 2);
        assert_eq!(result.speculative.accepted_draft_tokens, 2);
        assert_eq!(result.speculative.draft_waste_tokens, 2);
        assert_eq!(result.speculative.recovered_tokens, 2);
        assert_eq!(result.speculative.latency_p50_us, 18.0);
    }

    #[test]
    fn stochastic_seeded_run_repeats_exactly() {
        let c = Config {
            seed: 91,
            requests: 4,
            output_tokens: 16,
            draft_length: 3,
            acceptance_probability: 0.6,
            ..Config::default()
        };
        let first = simulate(&c).unwrap();
        let second = simulate(&c).unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert!(first.speculative.accepted_draft_tokens > 0);
        assert!(first.speculative.draft_waste_tokens > 0);
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 0.5), 2.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 0.95), 4.0);
    }
}
