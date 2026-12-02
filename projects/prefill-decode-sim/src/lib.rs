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
    /// Maximum number of requests waiting in each stage queue (in-service excluded).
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
    kind: Kind,
}
#[derive(Clone, Copy, Debug)]
enum Kind {
    Arrival,
    PrefillDone,
    DecodeDone,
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
    let shared = cfg.policy == Policy::Shared;
    let pcount = if shared {
        cfg.prefill_workers.min(cfg.decode_workers)
    } else {
        cfg.prefill_workers
    };
    let dcount = if shared { pcount } else { cfg.decode_workers };
    let mut pfree = vec![0.0; pcount];
    let mut dfree = vec![0.0; dcount];
    let mut pq = std::collections::VecDeque::<usize>::new();
    let mut dq = std::collections::VecDeque::<usize>::new();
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
    for (i, r) in workload.iter().enumerate() {
        push(
            &mut events,
            &mut seq,
            Event {
                time: r.arrival,
                request: i,
                kind: Kind::Arrival,
            },
        );
    }
    let (mut rejected, mut misses, mut completed) = (0, 0, 0);
    let (mut pb, mut db, mut end, mut tokens) = (0.0, 0.0, 0.0, 0_u64);
    let (mut waits, mut ttfts, mut itls) = (Vec::new(), Vec::new(), Vec::new());
    let mut queue_wait = Vec::new();
    while let Some(Reverse(t)) = events.pop() {
        let e = t.event;
        match e.kind {
            Kind::Arrival => {
                let pworker = pfree.iter().position(|v| *v <= t.time);
                if let Some(worker) = pworker {
                    queue_wait.push(0.0);
                    start_prefill(
                        e.request,
                        t.time,
                        worker,
                        &workload,
                        cfg,
                        &mut pfree,
                        &mut pb,
                        &mut waits,
                        &mut events,
                        &mut seq,
                    );
                } else if pq.len() < cfg.queue_capacity {
                    pq.push_back(e.request);
                } else {
                    rejected += 1;
                }
            }
            Kind::PrefillDone => {
                let free_d = dfree.iter().position(|v| *v <= t.time);
                if let Some(w) = free_d {
                    start_decode(
                        e.request,
                        t.time,
                        w,
                        &workload,
                        cfg,
                        &mut dfree,
                        &mut db,
                        &mut ttfts,
                        &mut itls,
                        &mut events,
                        &mut seq,
                    );
                } else if dq.len() < cfg.queue_capacity {
                    dq.push_back(e.request);
                } else {
                    rejected += 1;
                }
                if let Some(w) = pfree.iter().position(|v| *v <= t.time) {
                    if let Some(r) = pq.pop_front() {
                        queue_wait.push(t.time - workload[r].arrival);
                        start_prefill(
                            r,
                            t.time,
                            w,
                            &workload,
                            cfg,
                            &mut pfree,
                            &mut pb,
                            &mut waits,
                            &mut events,
                            &mut seq,
                        );
                    }
                }
            }
            Kind::DecodeDone => {
                let r = &workload[e.request];
                if r.deadline.is_some_and(|d| t.time > d) {
                    misses += 1;
                } else {
                    completed += 1;
                }
                end = end.max(t.time);
                tokens += r.output_tokens as u64;
                if let Some(w) = dfree.iter().position(|v| *v <= t.time) {
                    if let Some(r) = dq.pop_front() {
                        start_decode(
                            r,
                            t.time,
                            w,
                            &workload,
                            cfg,
                            &mut dfree,
                            &mut db,
                            &mut ttfts,
                            &mut itls,
                            &mut events,
                            &mut seq,
                        );
                    }
                }
            }
        }
    }
    queue_wait.extend(waits);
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
            pb / (end * pcount as f64)
        } else {
            0.0
        },
        decode_utilization: if end > 0.0 {
            db / (end * dcount as f64)
        } else {
            0.0
        },
        makespan_seconds: end,
        prefill_service_rate: cfg.prefill_tokens_per_second,
    })
}

fn start_prefill(
    r: usize,
    now: f64,
    w: usize,
    work: &[Request],
    cfg: &Config,
    free: &mut [f64],
    busy: &mut f64,
    waits: &mut Vec<f64>,
    events: &mut BinaryHeap<Reverse<Timed>>,
    seq: &mut u64,
) {
    let start = now.max(work[r].arrival);
    let finish = start + work[r].prompt_tokens as f64 / cfg.prefill_tokens_per_second;
    free[w] = finish;
    *busy += finish - start;
    waits.push(start - work[r].arrival);
    events.push(Reverse(Timed {
        time: finish,
        sequence: *seq,
        event: Event {
            time: finish,
            request: r,
            kind: Kind::PrefillDone,
        },
    }));
    *seq += 1;
}
fn start_decode(
    r: usize,
    now: f64,
    w: usize,
    work: &[Request],
    cfg: &Config,
    free: &mut [f64],
    busy: &mut f64,
    ttft: &mut Vec<f64>,
    itl: &mut Vec<f64>,
    events: &mut BinaryHeap<Reverse<Timed>>,
    seq: &mut u64,
) {
    let rate = cfg.decode_tokens_per_second;
    let finish = now + work[r].output_tokens as f64 / rate;
    free[w] = finish;
    *busy += finish - now;
    ttft.push(now + 1.0 / rate - work[r].arrival);
    if work[r].output_tokens > 1 {
        for _ in 1..work[r].output_tokens {
            itl.push(1.0 / rate);
        }
    }
    events.push(Reverse(Timed {
        time: finish,
        sequence: *seq,
        event: Event {
            time: finish,
            request: r,
            kind: Kind::DecodeDone,
        },
    }));
    *seq += 1;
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
