use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Request {
    pub id: u64,
    pub arrival_ms: f64,
    pub prompt_tokens: u32,
    pub decode_tokens: u32,
    pub deadline_ms: f64,
    pub priority: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HardwareCapacity {
    pub max_sequences: usize,
    pub max_batch_tokens: u64,
    pub max_prompt_tokens: u32,
    pub max_decode_tokens: u32,
    pub prefill_tokens_per_ms: f64,
    pub decode_tokens_per_ms: f64,
    pub batch_overhead_ms: f64,
}

impl HardwareCapacity {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_sequences == 0
            || self.max_batch_tokens == 0
            || self.max_prompt_tokens == 0
            || self.max_decode_tokens == 0
        {
            return Err("hardware batch limits must be positive".into());
        }
        if !self.prefill_tokens_per_ms.is_finite()
            || self.prefill_tokens_per_ms <= 0.0
            || !self.decode_tokens_per_ms.is_finite()
            || self.decode_tokens_per_ms <= 0.0
            || !self.batch_overhead_ms.is_finite()
            || self.batch_overhead_ms < 0.0
        {
            return Err("hardware rates must be positive and overhead nonnegative".into());
        }
        Ok(())
    }

    fn rejection_reason(&self, request: &Request) -> Option<&'static str> {
        if request.prompt_tokens == 0
            || request.decode_tokens == 0
            || request.prompt_tokens > self.max_prompt_tokens
            || request.decode_tokens > self.max_decode_tokens
        {
            Some("request_exceeds_hardware_limit")
        } else if u64::from(request.prompt_tokens) + u64::from(request.decode_tokens)
            > self.max_batch_tokens
        {
            Some("kv_capacity_exceeded")
        } else {
            None
        }
    }

    fn fits(&self, batch: &[usize], requests: &[Request], candidate: usize) -> bool {
        if batch.len() >= self.max_sequences {
            return false;
        }
        let used: u64 = batch
            .iter()
            .map(|&i| u64::from(requests[i].prompt_tokens) + u64::from(requests[i].decode_tokens))
            .sum();
        used + u64::from(requests[candidate].prompt_tokens)
            + u64::from(requests[candidate].decode_tokens)
            <= self.max_batch_tokens
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkloadSpec {
    pub requests: usize,
    pub arrival_rate_per_sec: f64,
    pub seed: u64,
    pub max_prompt_tokens: u32,
    pub max_decode_tokens: u32,
    pub deadline_ms: f64,
    pub priority_levels: u32,
}

impl WorkloadSpec {
    pub fn validate(&self) -> Result<(), String> {
        if self.requests == 0
            || self.max_prompt_tokens == 0
            || self.max_decode_tokens == 0
            || self.priority_levels == 0
        {
            return Err("workload counts and token limits must be positive".into());
        }
        if !self.arrival_rate_per_sec.is_finite()
            || self.arrival_rate_per_sec <= 0.0
            || !self.deadline_ms.is_finite()
            || self.deadline_ms <= 0.0
        {
            return Err("arrival rate and deadline must be positive and finite".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    FixedWindow,
    EarliestDeadline,
    PriorityAware,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SchedulerConfig {
    pub hardware: HardwareCapacity,
    pub max_queue_size: usize,
    pub batch_window_ms: f64,
    pub policy: Policy,
}

impl SchedulerConfig {
    pub fn validate(&self) -> Result<(), String> {
        self.hardware.validate()?;
        if self.max_queue_size == 0 {
            return Err("max_queue_size must be positive".into());
        }
        if !self.batch_window_ms.is_finite() || self.batch_window_ms < 0.0 {
            return Err("batch window must be finite and nonnegative".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestMetrics {
    pub request_id: u64,
    pub accepted: bool,
    pub arrival_ms: f64,
    pub start_ms: Option<f64>,
    pub completion_ms: Option<f64>,
    pub queue_ms: Option<f64>,
    pub time_to_first_token_ms: Option<f64>,
    pub deadline_missed: bool,
    pub rejection: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metrics {
    pub offered: usize,
    pub admitted: usize,
    pub rejected: usize,
    pub kv_capacity_rejections: usize,
    pub kv_peak_tokens: u64,
    pub kv_capacity_tokens: u64,
    pub completed: usize,
    pub deadline_misses: usize,
    pub mean_queue_ms: f64,
    pub p50_queue_ms: f64,
    pub p95_queue_ms: f64,
    pub p99_queue_ms: f64,
    pub p50_latency_ms: f64,
    pub p95_latency_ms: f64,
    pub p99_latency_ms: f64,
    pub p50_time_to_first_token_ms: f64,
    pub p95_time_to_first_token_ms: f64,
    pub makespan_ms: f64,
    pub throughput_per_sec: f64,
    pub sequence_utilization: f64,
    pub token_utilization: f64,
    pub requests: Vec<RequestMetrics>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub policy: Policy,
    pub metrics: Metrics,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComparisonConfig {
    pub workload: WorkloadSpec,
    pub hardware: HardwareCapacity,
    pub max_queue_size: usize,
    pub batch_window_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComparisonReport {
    pub seed: u64,
    pub request_count: usize,
    pub workload: Vec<Request>,
    pub reports: Vec<Report>,
}

pub fn compare(config: &ComparisonConfig) -> Result<ComparisonReport, String> {
    config.workload.validate()?;
    let requests = generate_workload(&config.workload)?;
    let reports = [
        Policy::Fifo,
        Policy::FixedWindow,
        Policy::EarliestDeadline,
        Policy::PriorityAware,
    ]
    .into_iter()
    .map(|policy| {
        let scheduler = SchedulerConfig {
            hardware: config.hardware.clone(),
            max_queue_size: config.max_queue_size,
            batch_window_ms: config.batch_window_ms,
            policy,
        };
        Ok(Report {
            policy,
            metrics: simulate(&scheduler, &requests)?,
        })
    })
    .collect::<Result<Vec<_>, String>>()?;
    Ok(ComparisonReport {
        seed: config.workload.seed,
        request_count: requests.len(),
        workload: requests,
        reports,
    })
}

struct Batch {
    finish_ms: f64,
    members: Vec<usize>,
}

struct Utilization {
    sequence_busy_ms: f64,
    token_busy_ms: f64,
    sequence_capacity_ms: f64,
    token_capacity_ms: f64,
}

pub fn generate_workload(spec: &WorkloadSpec) -> Result<Vec<Request>, String> {
    spec.validate()?;
    let mut rng = Rng(spec.seed);
    let mut arrival = 0.0;
    let mut requests = Vec::with_capacity(spec.requests);
    for id in 0..spec.requests {
        let u = rng.unit();
        arrival += -u.ln() * 1000.0 / spec.arrival_rate_per_sec;
        requests.push(Request {
            id: id as u64,
            arrival_ms: arrival,
            prompt_tokens: 1 + (rng.next() % u64::from(spec.max_prompt_tokens)) as u32,
            decode_tokens: 1 + (rng.next() % u64::from(spec.max_decode_tokens)) as u32,
            deadline_ms: arrival + spec.deadline_ms,
            priority: (rng.next() % u64::from(spec.priority_levels)) as i32,
        });
    }
    Ok(requests)
}

pub fn simulate(config: &SchedulerConfig, requests: &[Request]) -> Result<Metrics, String> {
    config.validate()?;
    let mut ids = std::collections::HashSet::new();
    for request in requests {
        if !request.arrival_ms.is_finite()
            || request.arrival_ms < 0.0
            || !request.deadline_ms.is_finite()
            || request.deadline_ms < request.arrival_ms
            || !ids.insert(request.id)
        {
            return Err("requests require unique ids and valid arrival/deadline times".into());
        }
    }
    let mut order: Vec<usize> = (0..requests.len()).collect();
    order.sort_by(|&a, &b| {
        requests[a]
            .arrival_ms
            .total_cmp(&requests[b].arrival_ms)
            .then(requests[a].id.cmp(&requests[b].id))
    });
    let mut results: Vec<Option<RequestMetrics>> = vec![None; requests.len()];
    let mut pending = Vec::<usize>::new();
    let mut batches = Vec::<Batch>::new();
    let mut next = 0;
    let mut now = 0.0_f64;
    let mut sequence_busy_ms = 0.0;
    let mut token_busy_ms = 0.0;
    let mut total_token_capacity_ms = 0.0;
    let mut total_sequence_capacity_ms = 0.0;
    let mut kv_peak_tokens = 0_u64;

    while next < order.len() || !pending.is_empty() || !batches.is_empty() {
        while next < order.len() && requests[order[next]].arrival_ms <= now {
            let index = order[next];
            let request = &requests[index];
            if let Some(reason) = config.hardware.rejection_reason(request) {
                results[index] = Some(rejected(request, reason));
            } else if pending.len() + batches.iter().map(|b| b.members.len()).sum::<usize>()
                >= config.max_queue_size
            {
                results[index] = Some(rejected(request, "queue_full"));
            } else {
                results[index] = Some(RequestMetrics {
                    request_id: request.id,
                    accepted: true,
                    arrival_ms: request.arrival_ms,
                    start_ms: None,
                    completion_ms: None,
                    queue_ms: None,
                    time_to_first_token_ms: None,
                    deadline_missed: false,
                    rejection: None,
                });
                pending.push(index);
            }
            next += 1;
        }
        let mut finished = Vec::new();
        batches.retain(|batch| {
            if batch.finish_ms <= now {
                finished.push((batch.finish_ms, batch.members.clone()));
                false
            } else {
                true
            }
        });
        for (finish, members) in finished {
            for index in members {
                let result = results[index]
                    .as_mut()
                    .expect("admitted requests have metrics");
                result.completion_ms = Some(finish);
                result.deadline_missed = finish > requests[index].deadline_ms;
            }
        }

        while !pending.is_empty() && batches.is_empty() {
            let first_arrival = pending
                .iter()
                .map(|&i| requests[i].arrival_ms)
                .fold(f64::INFINITY, f64::min);
            let window_end = first_arrival + config.batch_window_ms;
            let ready = next == order.len() || requests[order[next]].arrival_ms >= window_end;
            let at_capacity = pending.len() >= config.hardware.max_sequences;
            if !ready && !at_capacity && config.batch_window_ms > 0.0 {
                break;
            }
            let mut candidates = pending.clone();
            match config.policy {
                Policy::Fifo | Policy::FixedWindow => candidates.sort_by(|&a, &b| {
                    requests[a]
                        .arrival_ms
                        .total_cmp(&requests[b].arrival_ms)
                        .then(requests[a].id.cmp(&requests[b].id))
                }),
                Policy::EarliestDeadline => candidates.sort_by(|&a, &b| {
                    requests[a]
                        .deadline_ms
                        .total_cmp(&requests[b].deadline_ms)
                        .then(requests[a].arrival_ms.total_cmp(&requests[b].arrival_ms))
                        .then(requests[a].id.cmp(&requests[b].id))
                }),
                Policy::PriorityAware => candidates.sort_by(|&a, &b| {
                    requests[b]
                        .priority
                        .cmp(&requests[a].priority)
                        .then(requests[a].deadline_ms.total_cmp(&requests[b].deadline_ms))
                        .then(requests[a].id.cmp(&requests[b].id))
                }),
            }
            let mut members = Vec::new();
            let mut tokens = 0_u64;
            for index in candidates {
                if config.hardware.fits(&members, requests, index) {
                    tokens += u64::from(requests[index].prompt_tokens)
                        + u64::from(requests[index].decode_tokens);
                    members.push(index);
                }
            }
            if members.is_empty() {
                return Err("validated request could not fit in an empty batch".into());
            }
            kv_peak_tokens = kv_peak_tokens.max(tokens);
            pending.retain(|index| !members.contains(index));
            let start = now.max(
                members
                    .iter()
                    .map(|&i| requests[i].arrival_ms)
                    .fold(0.0, f64::max),
            );
            let prefill = members
                .iter()
                .map(|&i| f64::from(requests[i].prompt_tokens))
                .sum::<f64>()
                / config.hardware.prefill_tokens_per_ms;
            let decode = members
                .iter()
                .map(|&i| f64::from(requests[i].decode_tokens))
                .fold(0.0, f64::max)
                / config.hardware.decode_tokens_per_ms;
            let duration = config.hardware.batch_overhead_ms + prefill + decode;
            for &index in &members {
                let result = results[index]
                    .as_mut()
                    .expect("admitted requests have metrics");
                result.start_ms = Some(start);
                result.queue_ms = Some(start - requests[index].arrival_ms);
                result.time_to_first_token_ms = Some(
                    start + f64::from(requests[index].prompt_tokens)
                        / config.hardware.prefill_tokens_per_ms
                        - requests[index].arrival_ms,
                );
            }
            sequence_busy_ms += duration * members.len() as f64;
            token_busy_ms += duration * tokens as f64;
            batches.push(Batch {
                finish_ms: start + duration,
                members,
            });
            if config.batch_window_ms == 0.0 {
                continue;
            }
            if !batches.is_empty() {
                break;
            }
        }

        let next_arrival = if next < order.len() {
            requests[order[next]].arrival_ms
        } else {
            f64::INFINITY
        };
        let next_finish = batches
            .iter()
            .map(|batch| batch.finish_ms)
            .fold(f64::INFINITY, f64::min);
        let next_window = if batches.is_empty() {
            pending
                .iter()
                .map(|&i| requests[i].arrival_ms + config.batch_window_ms)
                .fold(f64::INFINITY, f64::min)
        } else {
            f64::INFINITY
        };
        let future = next_arrival.min(next_finish).min(next_window);
        if future.is_finite() {
            let elapsed = (future - now).max(0.0);
            total_sequence_capacity_ms += elapsed * config.hardware.max_sequences as f64;
            total_token_capacity_ms += elapsed * config.hardware.max_batch_tokens as f64;
            now = future.max(now);
        } else if !pending.is_empty() {
            now = pending
                .iter()
                .map(|&i| requests[i].arrival_ms)
                .fold(now, f64::max)
                + config.batch_window_ms;
        } else {
            break;
        }
    }

    let metrics = assemble_metrics(
        requests,
        results,
        Utilization {
            sequence_busy_ms,
            token_busy_ms,
            sequence_capacity_ms: total_sequence_capacity_ms,
            token_capacity_ms: total_token_capacity_ms,
        },
        kv_peak_tokens,
        config.hardware.max_batch_tokens,
    );
    Ok(metrics)
}

fn rejected(request: &Request, reason: &str) -> RequestMetrics {
    RequestMetrics {
        request_id: request.id,
        accepted: false,
        arrival_ms: request.arrival_ms,
        start_ms: None,
        completion_ms: None,
        queue_ms: None,
        time_to_first_token_ms: None,
        deadline_missed: false,
        rejection: Some(reason.into()),
    }
}

fn percentile(values: &mut [f64], percentile: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * percentile).ceil() as usize]
}

fn assemble_metrics(
    requests: &[Request],
    results: Vec<Option<RequestMetrics>>,
    utilization: Utilization,
    kv_peak_tokens: u64,
    kv_capacity_tokens: u64,
) -> Metrics {
    let mut rows: Vec<RequestMetrics> = results
        .into_iter()
        .enumerate()
        .map(|(i, row)| row.unwrap_or_else(|| rejected(&requests[i], "not_scheduled")))
        .collect();
    rows.sort_by_key(|row| row.request_id);
    let queue: Vec<f64> = rows.iter().filter_map(|row| row.queue_ms).collect();
    let mut latencies: Vec<f64> = rows
        .iter()
        .filter_map(|row| row.completion_ms.map(|finish| finish - row.arrival_ms))
        .collect();
    let mut ttfts: Vec<f64> = rows
        .iter()
        .filter_map(|row| row.time_to_first_token_ms)
        .collect();
    let queue_sum: f64 = queue.iter().sum();
    let offered = requests.len();
    let admitted = rows.iter().filter(|row| row.accepted).count();
    let completed = rows
        .iter()
        .filter(|row| row.completion_ms.is_some())
        .count();
    let deadline_misses = rows.iter().filter(|row| row.deadline_missed).count();
    let makespan_ms = rows
        .iter()
        .filter_map(|row| row.completion_ms)
        .fold(0.0_f64, f64::max);
    let p50_queue_ms = percentile(&mut queue.clone(), 0.50);
    let p95_queue_ms = percentile(&mut queue.clone(), 0.95);
    let p99_queue_ms = percentile(&mut queue.clone(), 0.99);
    let p50_latency_ms = percentile(&mut latencies.clone(), 0.50);
    let p95_latency_ms = percentile(&mut latencies.clone(), 0.95);
    let p99_latency_ms = percentile(&mut latencies, 0.99);
    let p50_time_to_first_token_ms = percentile(&mut ttfts.clone(), 0.50);
    let p95_time_to_first_token_ms = percentile(&mut ttfts, 0.95);
    let kv_capacity_rejections = rows
        .iter()
        .filter(|row| row.rejection.as_deref() == Some("kv_capacity_exceeded"))
        .count();
    Metrics {
        offered,
        admitted,
        rejected: offered - admitted,
        kv_capacity_rejections,
        kv_peak_tokens,
        kv_capacity_tokens,
        completed,
        deadline_misses,
        mean_queue_ms: if queue.is_empty() {
            0.0
        } else {
            queue_sum / queue.len() as f64
        },
        p50_queue_ms,
        p95_queue_ms,
        p99_queue_ms,
        p50_latency_ms,
        p95_latency_ms,
        p99_latency_ms,
        p50_time_to_first_token_ms,
        p95_time_to_first_token_ms,
        makespan_ms,
        throughput_per_sec: if makespan_ms > 0.0 {
            completed as f64 * 1000.0 / makespan_ms
        } else {
            0.0
        },
        sequence_utilization: if utilization.sequence_capacity_ms > 0.0 {
            (utilization.sequence_busy_ms / utilization.sequence_capacity_ms).min(1.0)
        } else {
            0.0
        },
        token_utilization: if utilization.token_capacity_ms > 0.0 {
            (utilization.token_busy_ms / utilization.token_capacity_ms).min(1.0)
        } else {
            0.0
        },
        requests: rows,
    }
}

#[derive(Clone, Copy)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        ((self.next() >> 11) as f64 + 1.0) / ((1_u64 << 53) as f64 + 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(policy: Policy, sequences: usize, tokens: u64, window: f64) -> SchedulerConfig {
        SchedulerConfig {
            hardware: HardwareCapacity {
                max_sequences: sequences,
                max_batch_tokens: tokens,
                max_prompt_tokens: 100,
                max_decode_tokens: 100,
                prefill_tokens_per_ms: 10.0,
                decode_tokens_per_ms: 10.0,
                batch_overhead_ms: 1.0,
            },
            max_queue_size: 100,
            batch_window_ms: window,
            policy,
        }
    }

    #[test]
    fn capacity_rejects_oversize_and_batches_respect_token_budget() {
        let cfg = config(Policy::FixedWindow, 3, 10, 0.0);
        let requests = vec![
            Request {
                id: 1,
                arrival_ms: 0.0,
                prompt_tokens: 20,
                decode_tokens: 1,
                deadline_ms: 100.0,
                priority: 0,
            },
            Request {
                id: 2,
                arrival_ms: 1.0,
                prompt_tokens: 4,
                decode_tokens: 1,
                deadline_ms: 100.0,
                priority: 0,
            },
            Request {
                id: 3,
                arrival_ms: 1.0,
                prompt_tokens: 4,
                decode_tokens: 1,
                deadline_ms: 100.0,
                priority: 0,
            },
        ];
        let result = simulate(&cfg, &requests).unwrap();
        assert_eq!(result.rejected, 1);
        assert_eq!(result.kv_capacity_rejections, 1);
        assert!(result.kv_peak_tokens <= result.kv_capacity_tokens);
        assert_eq!(result.kv_capacity_tokens, 10);
        assert_eq!(result.completed, 2);
    }

    #[test]
    fn seeded_workloads_and_simulations_are_reproducible() {
        let spec = WorkloadSpec {
            requests: 20,
            arrival_rate_per_sec: 40.0,
            seed: 17,
            max_prompt_tokens: 8,
            max_decode_tokens: 8,
            deadline_ms: 20.0,
            priority_levels: 3,
        };
        let a = generate_workload(&spec).unwrap();
        let b = generate_workload(&spec).unwrap();
        assert_eq!(a, b);
        let cfg = config(Policy::EarliestDeadline, 4, 40, 2.0);
        assert_eq!(
            serde_json::to_string(&simulate(&cfg, &a).unwrap()).unwrap(),
            serde_json::to_string(&simulate(&cfg, &b).unwrap()).unwrap()
        );
    }

    #[test]
    fn comparison_reuses_one_seeded_trace_across_all_policies() {
        let config = ComparisonConfig {
            workload: WorkloadSpec {
                requests: 12,
                arrival_rate_per_sec: 25.0,
                seed: 91,
                max_prompt_tokens: 8,
                max_decode_tokens: 4,
                deadline_ms: 20.0,
                priority_levels: 3,
            },
            hardware: HardwareCapacity {
                max_sequences: 3,
                max_batch_tokens: 24,
                max_prompt_tokens: 16,
                max_decode_tokens: 8,
                prefill_tokens_per_ms: 10.0,
                decode_tokens_per_ms: 10.0,
                batch_overhead_ms: 0.5,
            },
            max_queue_size: 20,
            batch_window_ms: 1.0,
        };
        let first = compare(&config).unwrap();
        let second = compare(&config).unwrap();
        assert_eq!(first.seed, 91);
        assert_eq!(first.request_count, 12);
        assert_eq!(first.reports.len(), 4);
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
        assert!(first
            .reports
            .iter()
            .all(|report| report.metrics.offered == 12));
    }

    #[test]
    fn deadline_misses_are_counted_per_request() {
        let cfg = config(Policy::EarliestDeadline, 1, 100, 0.0);
        let request = Request {
            id: 9,
            arrival_ms: 0.0,
            prompt_tokens: 10,
            decode_tokens: 10,
            deadline_ms: 1.0,
            priority: 0,
        };
        assert_eq!(simulate(&cfg, &[request]).unwrap().deadline_misses, 1);
    }

    #[test]
    fn priority_policy_selects_high_priority_request_first() {
        let cfg = config(Policy::PriorityAware, 1, 100, 0.0);
        let requests = vec![
            Request {
                id: 1,
                arrival_ms: 0.0,
                prompt_tokens: 1,
                decode_tokens: 1,
                deadline_ms: 100.0,
                priority: 0,
            },
            Request {
                id: 2,
                arrival_ms: 0.0,
                prompt_tokens: 1,
                decode_tokens: 1,
                deadline_ms: 100.0,
                priority: 9,
            },
        ];
        let result = simulate(&cfg, &requests).unwrap();
        let first = result
            .requests
            .iter()
            .find(|row| row.start_ms == Some(0.0))
            .unwrap();
        assert_eq!(first.request_id, 2);
    }
}
