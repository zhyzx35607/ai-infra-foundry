use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workload {
    pub operations: Vec<Operation>,
    pub costs: CostModel,
    pub policies: Vec<Policy>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Operation {
    pub size_bytes: u64,
    pub arrival_ms: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CostModel {
    pub syscall_fixed_us: f64,
    pub per_byte_us: f64,
    pub queueing_delay_us: f64,
    pub max_batch_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Policy {
    Immediate,
    FixedCount { count: usize },
    Deadline { max_count: usize, deadline_us: f64 },
}

#[derive(Clone, Debug, Serialize)]
pub struct ResultRow {
    pub policy: Policy,
    pub operations: usize,
    pub syscalls: usize,
    pub throughput_ops_per_sec: f64,
    pub total_bytes: u64,
    pub batch_sizes: Vec<usize>,
    pub mean_batch_size: f64,
    pub mean_queue_delay_us: f64,
    pub p95_queue_delay_us: f64,
    pub p99_latency_us: f64,
    pub modeled_completion_us: f64,
}

#[derive(Serialize)]
pub struct Report {
    pub assumptions: &'static str,
    pub results: Vec<ResultRow>,
}

impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        if self.operations.is_empty() {
            return Err("operations must not be empty".into());
        }
        if self.policies.is_empty() {
            return Err("policies must not be empty".into());
        }
        let c = &self.costs;
        if !c.syscall_fixed_us.is_finite()
            || c.syscall_fixed_us < 0.0
            || !c.per_byte_us.is_finite()
            || c.per_byte_us < 0.0
            || !c.queueing_delay_us.is_finite()
            || c.queueing_delay_us < 0.0
            || c.max_batch_bytes == 0
        {
            return Err(
                "costs must be finite and non-negative, with positive max_batch_bytes".into(),
            );
        }
        let mut previous = -1.0;
        for op in &self.operations {
            if op.size_bytes == 0
                || op.size_bytes > c.max_batch_bytes
                || !op.arrival_ms.is_finite()
                || op.arrival_ms < 0.0
                || op.arrival_ms < previous
            {
                return Err("operations need positive sizes within max_batch_bytes and ordered finite arrival_ms".into());
            }
            previous = op.arrival_ms;
        }
        for policy in &self.policies {
            match policy {
                Policy::Immediate => {}
                Policy::FixedCount { count } if *count > 0 => {}
                Policy::Deadline {
                    max_count,
                    deadline_us,
                } if *max_count > 0 && deadline_us.is_finite() && *deadline_us >= 0.0 => {}
                _ => {
                    return Err(
                        "batch counts must be positive and deadlines finite and non-negative"
                            .into(),
                    )
                }
            }
        }
        Ok(())
    }
}

pub fn plan(workload: &Workload) -> Result<Report, String> {
    workload.validate()?;
    let mut results: Vec<_> = workload
        .policies
        .iter()
        .map(|p| simulate(workload, p))
        .collect();
    results.sort_by(|a, b| {
        a.modeled_completion_us
            .total_cmp(&b.modeled_completion_us)
            .then_with(|| a.p99_latency_us.total_cmp(&b.p99_latency_us))
    });
    Ok(Report { assumptions: "Single serial worker; FIFO arrivals; each batch pays fixed syscall overhead and per-byte cost once; queueing_delay_us is a fixed per-batch delay; batching waits for count, byte cap, or deadline from first arrival. No kernel, scheduler, contention, or tracing effects are modeled.", results })
}

fn simulate(w: &Workload, policy: &Policy) -> ResultRow {
    let mut batches: Vec<Vec<usize>> = Vec::new();
    let mut batch = Vec::new();
    let mut bytes = 0_u64;
    let mut first_arrival = 0.0;
    let flush = |batches: &mut Vec<Vec<usize>>, batch: &mut Vec<usize>, bytes: &mut u64| {
        if !batch.is_empty() {
            batches.push(std::mem::take(batch));
            *bytes = 0;
        }
    };
    for (i, op) in w.operations.iter().enumerate() {
        if !batch.is_empty() {
            if let Policy::Deadline { deadline_us, .. } = policy {
                if (op.arrival_ms - first_arrival) * 1000.0 > *deadline_us {
                    flush(&mut batches, &mut batch, &mut bytes);
                }
            }
        }
        if batch.is_empty() {
            first_arrival = op.arrival_ms;
        }
        let count_limit = match policy {
            Policy::Immediate => 1,
            Policy::FixedCount { count } => *count,
            Policy::Deadline { max_count, .. } => *max_count,
        };
        if !batch.is_empty() && bytes + op.size_bytes > w.costs.max_batch_bytes {
            flush(&mut batches, &mut batch, &mut bytes);
            first_arrival = op.arrival_ms;
        }
        batch.push(i);
        bytes += op.size_bytes;
        if batch.len() >= count_limit {
            flush(&mut batches, &mut batch, &mut bytes);
        }
    }
    flush(&mut batches, &mut batch, &mut bytes);
    let mut finish = 0.0_f64;
    let mut delays = Vec::with_capacity(w.operations.len());
    let mut latencies = Vec::with_capacity(w.operations.len());
    let mut total_bytes = 0_u64;
    for members in &batches {
        let start = w.operations[members[0]].arrival_ms * 1000.0;
        let ready = members
            .iter()
            .map(|i| w.operations[*i].arrival_ms * 1000.0)
            .fold(start, f64::max);
        let batch_bytes: u64 = members.iter().map(|i| w.operations[*i].size_bytes).sum();
        total_bytes += batch_bytes;
        let begin = finish.max(ready);
        for i in members {
            delays.push(begin - w.operations[*i].arrival_ms * 1000.0);
        }
        finish = begin
            + w.costs.queueing_delay_us
            + w.costs.syscall_fixed_us
            + w.costs.per_byte_us * batch_bytes as f64;
        for i in members {
            latencies.push(finish - w.operations[*i].arrival_ms * 1000.0);
        }
    }
    let duration_us = finish.max(1.0);
    let mut batch_sizes: Vec<_> = batches.iter().map(Vec::len).collect();
    batch_sizes.sort_unstable();
    let mut d = delays;
    d.sort_by(f64::total_cmp);
    latencies.sort_by(f64::total_cmp);
    ResultRow {
        policy: policy.clone(),
        operations: w.operations.len(),
        syscalls: batches.len(),
        throughput_ops_per_sec: w.operations.len() as f64 * 1_000_000.0 / duration_us,
        total_bytes,
        mean_batch_size: w.operations.len() as f64 / batches.len() as f64,
        batch_sizes,
        mean_queue_delay_us: d.iter().sum::<f64>() / d.len() as f64,
        p95_queue_delay_us: percentile(&d, 0.95),
        p99_latency_us: percentile(&latencies, 0.99),
        modeled_completion_us: finish,
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).ceil() as usize]
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Workload {
        Workload {
            operations: (0..8)
                .map(|i| Operation {
                    size_bytes: 64,
                    arrival_ms: i as f64 * 0.01,
                })
                .collect(),
            costs: CostModel {
                syscall_fixed_us: 100.0,
                per_byte_us: 0.01,
                queueing_delay_us: 10.0,
                max_batch_bytes: 1024,
            },
            policies: vec![
                Policy::Immediate,
                Policy::FixedCount { count: 4 },
                Policy::Deadline {
                    max_count: 8,
                    deadline_us: 1000.0,
                },
            ],
        }
    }
    #[test]
    fn sweep_is_deterministic_and_batching_reduces_syscalls() {
        let w = sample();
        let a = serde_json::to_vec(&plan(&w).unwrap()).unwrap();
        let b = serde_json::to_vec(&plan(&w).unwrap()).unwrap();
        assert_eq!(a, b);
        let report = plan(&w).unwrap();
        let immediate = report
            .results
            .iter()
            .find(|r| r.policy == Policy::Immediate)
            .unwrap();
        let fixed = report
            .results
            .iter()
            .find(|r| r.policy == Policy::FixedCount { count: 4 })
            .unwrap();
        assert_eq!(immediate.syscalls, 8);
        assert_eq!(fixed.syscalls, 2);
        assert!(fixed.modeled_completion_us < immediate.modeled_completion_us);
        assert!(fixed.mean_queue_delay_us > 0.0);
    }
    #[test]
    fn validates_monotonic_arrivals_and_bounds() {
        let mut w = sample();
        w.operations[1].arrival_ms = -1.0;
        assert!(w.validate().is_err());
    }
}
