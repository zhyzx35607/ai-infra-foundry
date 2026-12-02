use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub model: Model,
    pub workload: Workload,
    pub hardware: Hardware,
    pub topology: Topology,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub layers: u64,
    pub hidden_size: u64,
    pub attention_heads: u64,
    pub dtype_bytes: u64,
    pub flops_per_mac: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub sequence_length: u64,
    pub batch_size: u64,
    pub context_ranks: u64,
    pub mode: Mode,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Inference,
    Training,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hardware {
    pub memory_bytes: u64,
    pub peak_flops_per_second: u64,
    pub link_bandwidth_bytes_per_second: u64,
    pub link_latency_seconds: f64,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Topology {
    Ring,
    FullyConnected,
}

#[derive(Debug, Clone, Serialize)]
pub struct StrategyEstimate {
    pub strategy: String,
    pub bytes_transferred_per_rank: u64,
    pub hops_per_rank: u64,
    pub communication_seconds: f64,
    pub activation_bytes_per_rank: u64,
    pub compute_flops_per_rank: u64,
    pub compute_seconds: f64,
    pub estimated_seconds: f64,
    pub feasible: bool,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub assumptions: Vec<String>,
    pub estimates: Vec<StrategyEstimate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SweepReport {
    pub seed: u64,
    pub samples: usize,
    pub sequence_lengths: Vec<u64>,
    pub estimates: Vec<StrategyEstimate>,
}

fn mul(values: &[u64], label: &str) -> Result<u64, String> {
    values.iter().try_fold(1u64, |a, &b| {
        a.checked_mul(b)
            .ok_or_else(|| format!("{label} overflows u64"))
    })
}

impl Config {
    pub fn parse(input: &str) -> Result<Self, String> {
        let c: Self = serde_json::from_str(input).map_err(|e| format!("invalid config: {e}"))?;
        c.validate()?;
        Ok(c)
    }
    pub fn validate(&self) -> Result<(), String> {
        let m = &self.model;
        let w = &self.workload;
        let h = &self.hardware;
        for (name, n) in [
            ("layers", m.layers),
            ("hidden_size", m.hidden_size),
            ("attention_heads", m.attention_heads),
            ("dtype_bytes", m.dtype_bytes),
            ("flops_per_mac", m.flops_per_mac),
            ("sequence_length", w.sequence_length),
            ("batch_size", w.batch_size),
            ("context_ranks", w.context_ranks),
            ("memory_bytes", h.memory_bytes),
            ("peak_flops_per_second", h.peak_flops_per_second),
            (
                "link_bandwidth_bytes_per_second",
                h.link_bandwidth_bytes_per_second,
            ),
        ] {
            if n == 0 {
                return Err(format!("{name} must be positive"));
            }
        }
        if !m.hidden_size.is_multiple_of(m.attention_heads) {
            return Err("hidden_size must be divisible by attention_heads".into());
        }
        if w.context_ranks > w.sequence_length {
            return Err("context_ranks cannot exceed sequence_length".into());
        }
        if !h.link_latency_seconds.is_finite() || h.link_latency_seconds < 0.0 {
            return Err("link_latency_seconds must be finite and nonnegative".into());
        }
        if self.topology == Topology::FullyConnected && w.context_ranks > 1 { /* supported collective model */
        }
        Ok(())
    }
    pub fn estimate(&self) -> Result<Report, String> {
        self.validate()?;
        let m = &self.model;
        let w = &self.workload;
        let h = &self.hardware;
        let local_seq = w.sequence_length / w.context_ranks;
        let local_elements = mul(
            &[w.batch_size, local_seq, m.hidden_size],
            "local activation elements",
        )?;
        let activation = mul(
            &[local_elements, m.dtype_bytes, m.layers],
            "activation memory",
        )?;
        let macs = mul(
            &[
                2,
                w.batch_size,
                w.sequence_length,
                m.hidden_size,
                m.hidden_size,
                m.layers,
            ],
            "compute FLOPs",
        )?;
        let compute = (macs as f64) / (w.context_ranks as f64);
        let mut estimates = Vec::new();
        for strategy in ["ring_attention", "all_gather"] {
            let (bytes, hops) = if w.context_ranks == 1 {
                (0, 0)
            } else if strategy == "ring_attention" {
                (
                    mul(
                        &[
                            2,
                            w.batch_size,
                            local_seq,
                            m.hidden_size,
                            m.dtype_bytes,
                            w.context_ranks - 1,
                        ],
                        "ring bytes",
                    )?,
                    w.context_ranks - 1,
                )
            } else {
                (
                    mul(
                        &[
                            w.batch_size,
                            local_seq,
                            m.hidden_size,
                            m.dtype_bytes,
                            w.context_ranks - 1,
                        ],
                        "all-gather bytes",
                    )?,
                    w.context_ranks - 1,
                )
            };
            let comm = (bytes as f64) / (h.link_bandwidth_bytes_per_second as f64)
                + (hops as f64) * h.link_latency_seconds;
            let comp = compute / (h.peak_flops_per_second as f64);
            let elapsed = comm + comp;
            let mut diagnostics = Vec::new();
            if activation > h.memory_bytes {
                diagnostics.push(format!(
                    "activation estimate {activation} bytes exceeds device memory {} bytes",
                    h.memory_bytes
                ));
            }
            if strategy == "ring_attention" && !w.sequence_length.is_multiple_of(w.context_ranks) {
                diagnostics.push(
                    "ring attention requires evenly divisible sequence shards in this planner"
                        .into(),
                );
            }
            let feasible = diagnostics.is_empty();
            estimates.push(StrategyEstimate {
                strategy: strategy.into(),
                bytes_transferred_per_rank: bytes,
                hops_per_rank: hops,
                communication_seconds: comm,
                activation_bytes_per_rank: activation,
                compute_flops_per_rank: compute as u64,
                compute_seconds: comp,
                estimated_seconds: elapsed,
                feasible,
                diagnostics,
            });
        }
        estimates.sort_by(|a, b| {
            a.estimated_seconds
                .total_cmp(&b.estimated_seconds)
                .then(a.strategy.cmp(&b.strategy))
        });
        Ok(Report { assumptions:vec!["Per-rank communication excludes protocol headers and assumes the configured link bandwidth is effective aggregate bandwidth.".into(),"Ring-attention traffic models exchange of K/V blocks over context_ranks - 1 rounds; all-gather models replication of each rank's local hidden-state shard.".into(),"Compute counts dense attention projections and attention score/value matrix products at 2 FLOPs per MAC; it excludes MLP, optimizer, and kernel overhead.".into(),"Activation memory estimates one retained hidden-state tensor per layer; workspace, gradients, and allocator overhead are excluded.".into(),"Latency is a bandwidth-plus-hop-latency communication estimate plus compute time; overlap is not modeled.".into()], estimates })
    }
}

pub fn seeded_sweep(config: &Config, seed: u64, samples: usize) -> Result<SweepReport, String> {
    if samples == 0 || samples > 10000 {
        return Err("samples must be in 1..=10000".into());
    }
    let mut state = seed;
    let mut rows = Vec::with_capacity(samples * 2);
    let mut sequence_lengths = Vec::with_capacity(samples);
    for _ in 0..samples {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let scale = 1 + (state % 4);
        let mut c = config.clone();
        c.workload.sequence_length = c
            .workload
            .sequence_length
            .checked_mul(scale)
            .ok_or("sweep sequence length overflows u64")?;
        c.workload.context_ranks = c.workload.context_ranks.min(c.workload.sequence_length);
        sequence_lengths.push(c.workload.sequence_length);
        rows.extend(c.estimate()?.estimates);
    }
    Ok(SweepReport {
        seed,
        samples,
        sequence_lengths,
        estimates: rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIXTURE: &str = include_str!("../fixtures/base.json");
    #[test]
    fn estimates_scale_and_seeded_sweep_is_repeatable() {
        let c = Config::parse(FIXTURE).unwrap();
        let base = c.estimate().unwrap();
        let mut longer = c.clone();
        longer.workload.sequence_length *= 2;
        let larger = longer.estimate().unwrap();
        assert!(larger.estimates.iter().all(|e| e.bytes_transferred_per_rank
            > base
                .estimates
                .iter()
                .find(|b| b.strategy == e.strategy)
                .unwrap()
                .bytes_transferred_per_rank));
        let mut more_ranks = c.clone();
        more_ranks.workload.context_ranks = 4;
        let higher = more_ranks.estimate().unwrap();
        assert!(higher.estimates.iter().all(|e| e.bytes_transferred_per_rank
            > base
                .estimates
                .iter()
                .find(|b| b.strategy == e.strategy)
                .unwrap()
                .bytes_transferred_per_rank));
        assert_eq!(
            serde_json::to_string(&seeded_sweep(&c, 42, 8).unwrap()).unwrap(),
            serde_json::to_string(&seeded_sweep(&c, 42, 8).unwrap()).unwrap()
        );
    }
}
