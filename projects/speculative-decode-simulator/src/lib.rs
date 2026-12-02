use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub seed: u64,
    pub requests: usize,
    pub output_tokens: usize,
    pub draft_length: usize,
    pub batch_size: usize,
    pub acceptance_probability: f64,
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
    pub verifier_tokens: usize,
    pub draft_tokens: usize,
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
    if values.is_empty() {
        return 0.0;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).ceil() as usize]
}
fn checked(c: &Config) -> Result<(), String> {
    if c.requests == 0 || c.output_tokens == 0 || c.draft_length == 0 || c.batch_size == 0 {
        return Err(
            "requests, output_tokens, draft_length, and batch_size must be positive".into(),
        );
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
    if c.draft_compute_us + c.draft_memory_us == 0.0
        || c.verifier_compute_us + c.verifier_memory_us == 0.0
        || c.recovery_compute_us + c.recovery_memory_us == 0.0
    {
        return Err("each operation must have positive combined compute and memory cost".into());
    }
    Ok(())
}
pub fn simulate(c: &Config) -> Result<ResultSet, String> {
    checked(c)?;
    let mut rng = Rng(c.seed.max(1));
    let draft = c.draft_compute_us + c.draft_memory_us;
    let verify = c.verifier_compute_us + c.verifier_memory_us;
    let recovery = c.recovery_compute_us + c.recovery_memory_us;
    let total = c.requests * c.output_tokens;
    let base_elapsed = total as f64 * verify / (c.batch_size as f64).sqrt();
    let baseline = Metrics {
        requests: c.requests,
        generated_tokens: total,
        latency_p50_us: c.output_tokens as f64 * verify,
        latency_p95_us: c.output_tokens as f64 * verify,
        latency_p99_us: c.output_tokens as f64 * verify,
        tokens_per_second: if base_elapsed == 0.0 {
            0.0
        } else {
            total as f64 * 1_000_000.0 / base_elapsed
        },
        verifier_tokens: total,
        draft_tokens: 0,
        recovered_tokens: 0,
        elapsed_us: base_elapsed,
    };
    let mut lat = Vec::with_capacity(c.requests);
    let (mut ver, mut dr, mut rec) = (0usize, 0usize, 0usize);
    let mut elapsed: f64 = 0.0;
    for _ in 0..c.requests {
        let mut made = 0;
        let mut time = 0.0;
        while made < c.output_tokens {
            let n = c.draft_length.min(c.output_tokens - made);
            dr += n;
            time += n as f64 * draft / (c.batch_size as f64).sqrt();
            let mut accepted = 0;
            for i in 0..n {
                let p = c
                    .acceptance_distribution
                    .get(i)
                    .copied()
                    .unwrap_or(c.acceptance_probability);
                if rng.unit() < p {
                    accepted += 1
                } else {
                    break;
                }
            }
            // One verifier pass scores every proposed token plus the next-token position.
            // A verifier scores the proposal positions; the bonus/recovery token
            // comes from the verifier pass and does not add another position.
            ver += n;
            time += ((n + 1) as f64 * verify) / (c.batch_size as f64).sqrt();
            let emitted = if accepted == n { n + 1 } else { accepted + 1 };
            if accepted < n {
                rec += 1;
                time += recovery;
            }
            made = (made + emitted).min(c.output_tokens);
        }
        elapsed = elapsed.max(time);
        lat.push(time);
    }
    let speculative = Metrics {
        requests: c.requests,
        generated_tokens: total,
        latency_p50_us: percentile(&lat, 0.50),
        latency_p95_us: percentile(&lat, 0.95),
        latency_p99_us: percentile(&lat, 0.99),
        tokens_per_second: if elapsed == 0.0 {
            0.0
        } else {
            total as f64 * 1_000_000.0 / elapsed
        },
        verifier_tokens: ver,
        draft_tokens: dr,
        recovered_tokens: rec,
        elapsed_us: elapsed,
    };
    let speedup = if c.acceptance_probability == 0.0
        || c.acceptance_distribution.iter().all(|p| *p == 0.0)
        || speculative.elapsed_us == 0.0
    {
        1.0
    } else {
        baseline.elapsed_us / speculative.elapsed_us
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
    fn deterministic_accounting_and_zero_acceptance_has_no_speedup() {
        let c = Config {
            requests: 4,
            output_tokens: 12,
            acceptance_probability: 0.0,
            ..Config::default()
        };
        let a = simulate(&c).unwrap();
        let b = simulate(&c).unwrap();
        assert_eq!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        assert_eq!(a.speculative.generated_tokens, 48);
        assert!(a.speculative.verifier_tokens >= 48);
        assert!(a.speedup <= 1.0);
    }
    #[test]
    fn acceptance_and_distribution_are_validated() {
        let c = Config {
            acceptance_probability: 1.1,
            ..Config::default()
        };
        assert!(simulate(&c).is_err());
        let c = Config {
            acceptance_distribution: vec![0.5],
            ..Config::default()
        };
        assert!(simulate(&c).is_err());
    }
}
