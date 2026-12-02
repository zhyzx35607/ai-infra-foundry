use serde::{Deserialize, Serialize};
use std::error::Error;

pub const MAX_TOKENS: usize = 100_000;
pub const MAX_EXPERTS: usize = 4_096;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub scores: Vec<Vec<f64>>,
    pub experts: usize,
    pub top_k: usize,
    pub capacity_factor: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    Drop,
    Reroute,
    Overflow,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Metrics {
    pub tokens: usize,
    pub assignments_requested: usize,
    pub assignments_accepted: usize,
    pub dropped_assignments: usize,
    pub rerouted_assignments: usize,
    pub overflow_assignments: usize,
    pub retained_tokens: usize,
    pub retention_rate: f64,
    pub expert_utilization: Vec<f64>,
    pub expert_loads: Vec<usize>,
    pub max_load: usize,
    pub mean_load: f64,
    pub load_imbalance: f64,
    pub dispatch_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub schema_version: u8,
    pub seed: u64,
    pub policy: OverflowPolicy,
    pub metrics: Metrics,
}

impl Workload {
    pub fn validate(&self) -> Result<(), Box<dyn Error>> {
        if self.experts == 0 || self.experts > MAX_EXPERTS {
            return Err("experts must be between 1 and 4096".into());
        }
        if self.scores.len() > MAX_TOKENS {
            return Err("workload exceeds 100000 tokens".into());
        }
        if self.top_k == 0 || self.top_k > self.experts {
            return Err("top_k must be between 1 and experts".into());
        }
        if !self.capacity_factor.is_finite()
            || self.capacity_factor < 0.0
            || self.capacity_factor > 1000.0
        {
            return Err("capacity_factor must be finite and in [0, 1000]".into());
        }
        for row in &self.scores {
            if row.len() != self.experts {
                return Err("each score row must match experts".into());
            }
            if row.iter().any(|v| !v.is_finite()) {
                return Err("scores must be finite numbers".into());
            }
        }
        Ok(())
    }

    pub fn generated(
        tokens: usize,
        experts: usize,
        top_k: usize,
        capacity_factor: f64,
        seed: u64,
    ) -> Result<Self, Box<dyn Error>> {
        if tokens > MAX_TOKENS
            || experts == 0
            || experts > MAX_EXPERTS
            || top_k == 0
            || top_k > experts
            || !capacity_factor.is_finite()
            || !(0.0..=1000.0).contains(&capacity_factor)
        {
            return Err("generated workload parameters out of bounds".into());
        }
        let mut rng = seed;
        let mut scores = Vec::with_capacity(tokens);
        for _ in 0..tokens {
            let mut row = Vec::with_capacity(experts);
            for _ in 0..experts {
                rng = rng.wrapping_add(0x9e3779b97f4a7c15);
                let mut z = rng;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
                z ^= z >> 31;
                row.push((z >> 11) as f64 / ((1u64 << 53) as f64));
            }
            scores.push(row);
        }
        Ok(Self {
            scores,
            experts,
            top_k,
            capacity_factor,
        })
    }
}

pub fn simulate(
    workload: &Workload,
    policy: OverflowPolicy,
    seed: u64,
) -> Result<Report, Box<dyn Error>> {
    workload.validate()?;
    let tokens = workload.scores.len();
    let capacity = ((tokens as f64 * workload.top_k as f64 / workload.experts as f64)
        * workload.capacity_factor)
        .ceil()
        .min(usize::MAX as f64) as usize;
    let mut loads = vec![0usize; workload.experts];
    let mut assignments_accepted = 0;
    let mut dropped_assignments = 0;
    let mut rerouted_assignments = 0;
    let mut overflow_assignments = 0;
    let mut retained_tokens = 0;
    for row in &workload.scores {
        let mut ranked: Vec<usize> = (0..workload.experts).collect();
        ranked.sort_by(|&a, &b| row[b].total_cmp(&row[a]).then_with(|| a.cmp(&b)));
        let mut accepted_for_token = 0;
        for &expert in ranked.iter().take(workload.top_k) {
            if loads[expert] < capacity {
                loads[expert] += 1;
                assignments_accepted += 1;
                accepted_for_token += 1;
                continue;
            }
            match policy {
                OverflowPolicy::Drop => dropped_assignments += 1,
                OverflowPolicy::Overflow => {
                    loads[expert] += 1;
                    assignments_accepted += 1;
                    overflow_assignments += 1;
                    accepted_for_token += 1;
                }
                OverflowPolicy::Reroute => {
                    if let Some(&alt) = ranked
                        .iter()
                        .skip(workload.top_k)
                        .find(|&&e| loads[e] < capacity)
                    {
                        loads[alt] += 1;
                        assignments_accepted += 1;
                        rerouted_assignments += 1;
                        accepted_for_token += 1;
                    } else {
                        dropped_assignments += 1;
                    }
                }
            }
        }
        if accepted_for_token > 0 {
            retained_tokens += 1;
        }
    }
    let max_load = loads.iter().copied().max().unwrap_or(0);
    let mean_load = if workload.experts == 0 {
        0.0
    } else {
        loads.iter().sum::<usize>() as f64 / workload.experts as f64
    };
    let load_imbalance = if mean_load == 0.0 {
        0.0
    } else {
        max_load as f64 / mean_load
    };
    let metrics = Metrics {
        tokens,
        assignments_requested: tokens * workload.top_k,
        assignments_accepted,
        dropped_assignments,
        rerouted_assignments,
        overflow_assignments,
        retained_tokens,
        retention_rate: if tokens == 0 {
            0.0
        } else {
            retained_tokens as f64 / tokens as f64
        },
        expert_utilization: loads
            .iter()
            .map(|&n| {
                if capacity == 0 {
                    0.0
                } else {
                    n as f64 / capacity as f64
                }
            })
            .collect(),
        expert_loads: loads,
        max_load,
        mean_load,
        load_imbalance,
        dispatch_bytes: (assignments_accepted as u64).saturating_mul(8),
    };
    Ok(Report {
        schema_version: 1,
        seed,
        policy,
        metrics,
    })
}

pub fn run_cli(args: &[String], input: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let value = |flag: &str, default: &str| {
        args.windows(2)
            .find(|w| w[0] == flag)
            .map(|w| w[1].clone())
            .unwrap_or_else(|| default.to_owned())
    };
    let seed: u64 = value("--seed", "1").parse()?;
    let workloads: Vec<Workload> = if args.iter().any(|a| a == "--generate") {
        vec![Workload::generated(
            value("--tokens", "128").parse()?,
            value("--experts", "8").parse()?,
            value("--top-k", "2").parse()?,
            value("--capacity-factor", "1.0").parse()?,
            seed,
        )?]
    } else {
        input
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let workload: Workload = serde_json::from_str(line)?;
                workload.validate()?;
                Ok(workload)
            })
            .collect::<Result<_, Box<dyn Error>>>()?
    };
    let policies: Vec<&str> = args
        .windows(2)
        .filter(|w| w[0] == "--policy")
        .map(|w| w[1].as_str())
        .collect();
    let default_policy = value("--policy", "drop");
    let policies: Vec<&str> = if policies.is_empty() {
        vec![&default_policy]
    } else {
        policies
    };
    let mut lines = Vec::new();
    for workload in workloads {
        for &name in &policies {
            let policy = match name {
                "drop" => OverflowPolicy::Drop,
                "reroute" => OverflowPolicy::Reroute,
                "overflow" => OverflowPolicy::Overflow,
                _ => return Err("policy must be drop, reroute, or overflow".into()),
            };
            lines.push(serde_json::to_string(&simulate(&workload, policy, seed)?)?);
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_ties_capacity_and_all_overflow_accounting() {
        let w = Workload {
            scores: vec![vec![1.0, 1.0], vec![1.0, 1.0], vec![1.0, 1.0]],
            experts: 2,
            top_k: 1,
            capacity_factor: 0.67,
        };
        let a = simulate(&w, OverflowPolicy::Drop, 7).unwrap();
        assert_eq!(a.metrics.expert_loads, vec![2, 0]);
        for p in [
            OverflowPolicy::Drop,
            OverflowPolicy::Reroute,
            OverflowPolicy::Overflow,
        ] {
            let r = simulate(&w, p, 7).unwrap();
            assert_eq!(
                r.metrics.assignments_requested,
                r.metrics.assignments_accepted + r.metrics.dropped_assignments
            );
            assert_eq!(
                r.metrics.assignments_accepted,
                r.metrics.expert_loads.iter().sum::<usize>()
            );
            assert_eq!(
                r.metrics.assignments_accepted,
                r.metrics.tokens * r.metrics.assignments_requested / r.metrics.tokens.max(1)
                    - r.metrics.dropped_assignments
            );
            if p == OverflowPolicy::Overflow {
                assert_eq!(
                    r.metrics.overflow_assignments,
                    r.metrics
                        .expert_loads
                        .iter()
                        .map(|&n| n.saturating_sub(2))
                        .sum::<usize>()
                );
            } else {
                assert!(r.metrics.expert_loads.iter().all(|&n| n <= 2));
            }
        }
    }
    #[test]
    fn seeded_cli_reports_repeat_exactly() {
        let args = [
            "--generate",
            "--tokens",
            "20",
            "--seed",
            "42",
            "--policy",
            "reroute",
        ]
        .map(str::to_owned);
        assert_eq!(run_cli(&args, "").unwrap(), run_cli(&args, "").unwrap());
    }
}
