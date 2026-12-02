use serde::{Deserialize, Serialize};

/// Per-request workload and hardware parameters. All costs are microseconds per token.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub seed: u64,
    pub requests: usize,
    pub output_tokens: usize,
    pub draft_length: usize,
    pub batch_size: usize,
    pub acceptance_probability: f64,
    /// Optional probability for each draft position (independent Bernoulli draws).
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
    /// Number of draft positions actually scored by the target.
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
    sorted[((sorted.len() - 1) as f64 * p).ceil() as usize]
}

fn checked(c: &Config) -> Result<(), String> {
    if c.requests == 0 || c.output_tokens == 0 || c.draft_length == 0 || c.batch_size == 0 {
        return Err(
            "requests, output_tokens, draft_length, and batch_size must be positive".into(),
        );
    }
    if c.requests > 100_000
        || c.output_tokens > 100_000
        || c.draft_length > 10_000
        || c.batch_size > 1_000_000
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
    if total > 10_000_000 {
        return Err("total generated token count exceeds the supported bound of 10000000".into());
    }
    if !c.acceptance_probability.is_finite() || !(0.0..=1.0).contains(&c.acceptance_probability) {
        return Err("acceptance_probability must be between zero and one".into());
    }
    if !c.acceptance_distribution.is_empty()
        && (c.acceptance_distribution.len() != c.draft_length
            || c.acceptance_distribution
                .iter()
                .any(|p| !p.is_finite() || !(0.0..=1.0).contains(p)))
    {
        return Err(
            "acceptance_distribution must contain one probability in [0,1] per draft position"
                .into(),
        );
    }
    let costs = [
        c.draft_compute_us,
        c.draft_memory_us,
        c.verifier_compute_us,
        c.verifier_memory_us,
        c.recovery_compute_us,
        c.recovery_memory_us,
    ];
    if costs.iter().any(|x| !x.is_finite() || *x < 0.0) {
        return Err("cost parameters must be finite and nonnegative".into());
    }
    let combined = [
        c.draft_compute_us + c.draft_memory_us,
        c.verifier_compute_us + c.verifier_memory_us,
        c.recovery_compute_us + c.recovery_memory_us,
    ];
    if combined.iter().any(|x| !x.is_finite()) || combined.contains(&0.0) {
        return Err(
            "each operation must have a finite positive combined compute and memory cost".into(),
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
/// stops on the first rejection. Each verification scores the proposed positions;
/// all-accepted batches emit one bonus token, while rejection emits one recovery token.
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
    let base_latency = c.output_tokens as f64 * verify;
    let base_elapsed = total as f64 * verify / root_batch;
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
            time += n as f64 * draft / root_batch;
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
            counters.verifier_tokens += n;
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
            (2, 3)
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
            requests: usize::MAX,
            ..Config::default()
        })
        .is_err());
    }
}
