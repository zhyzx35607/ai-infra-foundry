use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::BinaryHeap};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub arrival: f64,
    pub prompt_tokens: u32,
    pub output_tokens: u32,
    #[serde(default)]
    pub deadline: Option<f64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Shared,
    Separate,
    LoadAware,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub policy: Policy,
    pub prefill_workers: usize,
    pub decode_workers: usize,
    pub prefill_tokens_per_second: f64,
    pub decode_tokens_per_second: f64,
    /// Maximum number of admitted requests in service or waiting for either stage.
    pub queue_capacity: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            policy: Policy::Separate,
            prefill_workers: 2,
            decode_workers: 4,
            prefill_tokens_per_second: 1000.0,
            decode_tokens_per_second: 100.0,
            queue_capacity: 128,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Metrics {
    pub requests: usize,
    pub rejected: usize,
    pub deadline_misses: usize,
    pub completed: usize,
    pub mean_queue_delay_seconds: f64,
    pub p50_queue_delay_seconds: f64,
    pub p95_queue_delay_seconds: f64,
    pub mean_time_to_first_token_seconds: f64,
    pub mean_inter_token_latency_seconds: f64,
    pub tokens_per_second: f64,
    pub prefill_utilization: f64,
    pub decode_utilization: f64,
    pub makespan_seconds: f64,
    pub prefill_service_rate: f64,
}

#[derive(Clone, Copy, Debug)]
struct Event {
    time: f64,
    request: usize,
}
#[derive(Clone, Copy, Debug)]
struct Timed {
    time: f64,
    sequence: u64,
    event: Event,
}
impl PartialEq for Timed {
    fn eq(&self, o: &Self) -> bool {
        self.time.to_bits() == o.time.to_bits() && self.sequence == o.sequence
    }
}
impl Eq for Timed {}
impl PartialOrd for Timed {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Timed {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.time
            .total_cmp(&o.time)
            .then(self.sequence.cmp(&o.sequence))
    }
}

fn mean(x: &[f64]) -> f64 {
    if x.is_empty() {
        0.0
    } else {
        x.iter().sum::<f64>() / x.len() as f64
    }
}
fn quantile(x: &[f64], q: f64) -> f64 {
    if x.is_empty() {
        0.0
    } else {
        x[((x.len() - 1) as f64 * q).ceil() as usize]
    }
}

pub fn simulate(mut workload: Vec<Request>, cfg: &Config) -> anyhow::Result<Metrics> {
    if cfg.prefill_workers == 0
        || cfg.decode_workers == 0
        || cfg.queue_capacity == 0
        || !cfg.prefill_tokens_per_second.is_finite()
        || cfg.prefill_tokens_per_second <= 0.0
        || !cfg.decode_tokens_per_second.is_finite()
        || cfg.decode_tokens_per_second <= 0.0
    {
        anyhow::bail!("worker counts, rates, and queue capacity must be positive");
    }
    for r in &workload {
        if !r.arrival.is_finite()
            || r.arrival < 0.0
            || r.prompt_tokens == 0
            || r.output_tokens == 0
            || r.deadline.is_some_and(|d| !d.is_finite())
        {
            anyhow::bail!("invalid request {}", r.id);
        }
    }
    workload.sort_by(|a, b| {
        a.arrival
            .total_cmp(&b.arrival)
            .then_with(|| a.id.cmp(&b.id))
    });
    let shared_workers = cfg.prefill_workers + cfg.decode_workers;
    let mut shared_free = vec![0.0; shared_workers];
    let mut pfree = vec![0.0; cfg.prefill_workers];
    let mut dfree = vec![0.0; cfg.decode_workers];
    let mut events = BinaryHeap::<Reverse<Timed>>::new();
    let mut seq = 0_u64;
    let push = |events: &mut BinaryHeap<Reverse<Timed>>, seq: &mut u64, event: Event| {
        events.push(Reverse(Timed {
            time: event.time,
            sequence: *seq,
            event,
        }));
        *seq += 1;
    };
    let (mut rejected, mut misses, mut completed, mut active) = (0, 0, 0, 0);
    let (mut pb, mut db, mut end, mut tokens) = (0.0_f64, 0.0_f64, 0.0_f64, 0_u64);
    let (mut queue_wait, mut ttfts, mut itls) = (Vec::new(), Vec::new(), Vec::new());
    for (request, r) in workload.iter().enumerate() {
        while events.peek().is_some_and(|event| event.0.time <= r.arrival) {
            let Reverse(done) = events.pop().unwrap();
            active -= 1;
            let finished = &workload[done.event.request];
            if finished.deadline.is_some_and(|d| done.time > d) {
                misses += 1;
            } else {
                completed += 1;
            }
            end = end.max(done.time);
            tokens += finished.output_tokens as u64;
        }
        if active >= cfg.queue_capacity {
            rejected += 1;
            continue;
        }
        active += 1;
        let prefill = r.prompt_tokens as f64 / cfg.prefill_tokens_per_second;
        let decode = r.output_tokens as f64 / cfg.decode_tokens_per_second;
        let shared_worker = earliest(&shared_free);
        let shared_start = r.arrival.max(shared_free[shared_worker]);
        let shared_finish = shared_start + prefill + decode;
        let prefill_worker = earliest(&pfree);
        let decode_worker = earliest(&dfree);
        let separate_prefill_start = r.arrival.max(pfree[prefill_worker]);
        let separate_decode_start = (separate_prefill_start + prefill).max(dfree[decode_worker]);
        let separate_finish = separate_decode_start + decode;
        let use_shared = match cfg.policy {
            Policy::Shared => true,
            Policy::Separate => false,
            Policy::LoadAware => shared_finish < separate_finish,
        };
        let (prefill_start, decode_start, finish) = if use_shared {
            shared_free[shared_worker] = shared_finish;
            (shared_start, shared_start + prefill, shared_finish)
        } else {
            pfree[prefill_worker] = separate_prefill_start + prefill;
            dfree[decode_worker] = separate_finish;
            (
                separate_prefill_start,
                separate_decode_start,
                separate_finish,
            )
        };
        pb += prefill;
        db += decode;
        queue_wait.push(prefill_start - r.arrival);
        ttfts.push(decode_start + 1.0 / cfg.decode_tokens_per_second - r.arrival);
        if r.output_tokens > 1 {
            itls.push(1.0 / cfg.decode_tokens_per_second);
        }
        push(
            &mut events,
            &mut seq,
            Event {
                time: finish,
                request,
            },
        );
    }
    while let Some(Reverse(done)) = events.pop() {
        let r = &workload[done.event.request];
        if r.deadline.is_some_and(|d| done.time > d) {
            misses += 1;
        } else {
            completed += 1;
        }
        end = end.max(done.time);
        tokens += r.output_tokens as u64;
    }
    queue_wait.sort_by(f64::total_cmp);
    Ok(Metrics {
        requests: workload.len(),
        rejected,
        deadline_misses: misses,
        completed,
        mean_queue_delay_seconds: mean(&queue_wait),
        p50_queue_delay_seconds: quantile(&queue_wait, 0.5),
        p95_queue_delay_seconds: quantile(&queue_wait, 0.95),
        mean_time_to_first_token_seconds: mean(&ttfts),
        mean_inter_token_latency_seconds: mean(&itls),
        tokens_per_second: if end > 0.0 { tokens as f64 / end } else { 0.0 },
        prefill_utilization: if end > 0.0 {
            pb / (end
                * (if cfg.policy == Policy::Shared {
                    shared_workers
                } else {
                    cfg.prefill_workers
                }) as f64)
        } else {
            0.0
        },
        decode_utilization: if end > 0.0 {
            db / (end
                * (if cfg.policy == Policy::Shared {
                    shared_workers
                } else {
                    cfg.decode_workers
                }) as f64)
        } else {
            0.0
        },
        makespan_seconds: end,
        prefill_service_rate: cfg.prefill_tokens_per_second,
    })
}

fn earliest(free: &[f64]) -> usize {
    free.iter()
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(b.1))
        .map(|(worker, _)| worker)
        .unwrap()
}

pub fn generate(seed: u64, count: usize) -> Vec<Request> {
    let mut x = seed.max(1);
    (0..count)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            Request {
                id: format!("r{i:06}"),
                arrival: i as f64 * 0.02 + (x % 1000) as f64 / 1000.0 * 0.02,
                prompt_tokens: 32 + (x.rotate_left(17) % 480) as u32,
                output_tokens: 8 + (x.rotate_right(11) % 120) as u32,
                deadline: None,
            }
        })
        .collect()
}
