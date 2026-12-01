use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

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

// BinaryHeap needs total ordering. Time is finite and the monotonically assigned sequence
// provides deterministic FIFO ordering for simultaneous events.
#[derive(Clone, Copy, Debug)]
struct Timed {
    time: f64,
    sequence: u64,
    event: Event,
}
impl PartialEq for Timed {
    fn eq(&self, other: &Self) -> bool {
        self.time.to_bits() == other.time.to_bits() && self.sequence == other.sequence
    }
}
impl Eq for Timed {}
impl PartialOrd for Timed {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Timed {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.time
            .total_cmp(&other.time)
            .then(self.sequence.cmp(&other.sequence))
    }
}

fn mean(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        0.0
    } else {
        xs.iter().sum::<f64>() / xs.len() as f64
    }
}
fn quantile(xs: &[f64], q: f64) -> f64 {
    if xs.is_empty() {
        0.0
    } else {
        xs[((xs.len() - 1) as f64 * q).ceil() as usize]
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

    let mut p_free = vec![0.0_f64; cfg.prefill_workers];
    let mut d_free = vec![0.0_f64; cfg.decode_workers];
    let mut shared_free = vec![0.0_f64; cfg.prefill_workers.min(cfg.decode_workers)];
    let mut pq = Vec::<usize>::new();
    let mut dq = Vec::<usize>::new();
    let mut active = 0_usize;
    let (mut rejected, mut misses, mut completed) = (0, 0, 0);
    let (mut pbusy, mut dbusy, mut end, mut tokens) = (0.0_f64, 0.0_f64, 0.0_f64, 0_u64);
    let (mut waits, mut ttfts, mut itls) = (Vec::new(), Vec::new(), Vec::new());
    while let Some(Reverse(timed)) = events.pop() {
        let e = timed.event;
        match e.kind {
            Kind::Arrival => {
                if active >= cfg.queue_capacity {
                    rejected += 1;
                    continue;
                }
                active += 1;
                let request = &workload[e.request];
                let shared_worker = shared_free
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap()
                    .0;
                let shared_start = timed.time.max(shared_free[shared_worker]);
                let shared_prefill = request.prompt_tokens as f64 / cfg.prefill_tokens_per_second;
                let shared_decode = request.output_tokens as f64 / cfg.decode_tokens_per_second;
                let shared_finish = shared_start + shared_prefill + shared_decode;
                let prefill_worker = p_free
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap()
                    .0;
                let decode_worker = d_free
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap()
                    .0;
                let separate_start = timed.time.max(p_free[prefill_worker]);
                let separate_prefill = separate_start + shared_prefill;
                let separate_finish = separate_prefill.max(d_free[decode_worker]) + shared_decode;
                let use_shared = cfg.policy == Policy::Shared
                    || (cfg.policy == Policy::LoadAware && shared_finish < separate_finish);
                if use_shared {
                    shared_free[shared_worker] = shared_finish;
                    waits.push(shared_start - request.arrival);
                    pbusy += shared_prefill;
                    dbusy += shared_decode;
                    ttfts.push(
                        shared_start + shared_prefill + 1.0 / cfg.decode_tokens_per_second
                            - request.arrival,
                    );
                    if request.output_tokens > 1 {
                        itls.push(1.0 / cfg.decode_tokens_per_second);
                    }
                    events.push(Reverse(Timed {
                        time: shared_finish,
                        sequence: seq,
                        event: Event {
                            time: shared_finish,
                            request: e.request,
                            kind: Kind::DecodeDone,
                        },
                    }));
                    seq += 1;
                } else {
                    pq.push(e.request);
                    schedule_prefill(
                        &mut pq,
                        &mut p_free,
                        &mut shared_free,
                        &mut events,
                        &mut seq,
                        &workload,
                        cfg,
                        timed.time,
                        &mut waits,
                        &mut pbusy,
                    );
                }
            }
            Kind::PrefillDone => {
                dq.push(e.request);
                schedule_decode_separate(
                    &mut dq,
                    &mut d_free,
                    &mut events,
                    &mut seq,
                    &workload,
                    cfg,
                    timed.time,
                    &mut ttfts,
                    &mut itls,
                    &mut dbusy,
                );
                schedule_prefill(
                    &mut pq,
                    &mut p_free,
                    &mut shared_free,
                    &mut events,
                    &mut seq,
                    &workload,
                    cfg,
                    timed.time,
                    &mut waits,
                    &mut pbusy,
                );
            }
            Kind::DecodeDone => {
                active -= 1;
                let r = &workload[e.request];
                if r.deadline.is_some_and(|d| timed.time > d) {
                    misses += 1;
                } else {
                    completed += 1;
                }
                end = end.max(timed.time);
                tokens += r.output_tokens as u64;
                schedule_prefill(
                    &mut pq,
                    &mut p_free,
                    &mut shared_free,
                    &mut events,
                    &mut seq,
                    &workload,
                    cfg,
                    timed.time,
                    &mut waits,
                    &mut pbusy,
                );
                schedule_decode_separate(
                    &mut dq,
                    &mut d_free,
                    &mut events,
                    &mut seq,
                    &workload,
                    cfg,
                    timed.time,
                    &mut ttfts,
                    &mut itls,
                    &mut dbusy,
                );
            }
        }
    }
    waits.sort_by(f64::total_cmp);
    Ok(Metrics {
        requests: workload.len(),
        rejected,
        deadline_misses: misses,
        completed,
        mean_queue_delay_seconds: mean(&waits),
        p50_queue_delay_seconds: quantile(&waits, 0.5),
        p95_queue_delay_seconds: quantile(&waits, 0.95),
        mean_time_to_first_token_seconds: mean(&ttfts),
        mean_inter_token_latency_seconds: mean(&itls),
        tokens_per_second: if end > 0.0 { tokens as f64 / end } else { 0.0 },
        prefill_utilization: if end > 0.0 {
            pbusy / (end * cfg.prefill_workers as f64)
        } else {
            0.0
        },
        decode_utilization: if end > 0.0 {
            dbusy / (end * cfg.decode_workers as f64)
        } else {
            0.0
        },
        makespan_seconds: end,
        prefill_service_rate: cfg.prefill_tokens_per_second,
    })
}

#[allow(clippy::too_many_arguments)]
fn schedule_prefill(
    queue: &mut Vec<usize>,
    free: &mut [f64],
    shared: &mut [f64],
    events: &mut BinaryHeap<Reverse<Timed>>,
    seq: &mut u64,
    w: &[Request],
    cfg: &Config,
    now: f64,
    waits: &mut Vec<f64>,
    busy: &mut f64,
) {
    let workers = if cfg.policy == Policy::Shared {
        shared
    } else {
        free
    };
    let mut i = 0;
    while i < workers.len() {
        if workers[i] <= now && !queue.is_empty() {
            let request = queue.remove(0);
            let start = now.max(w[request].arrival);
            let finish = start + w[request].prompt_tokens as f64 / cfg.prefill_tokens_per_second;
            workers[i] = finish;
            *busy += finish - start;
            waits.push(start - w[request].arrival);
            events.push(Reverse(Timed {
                time: finish,
                sequence: *seq,
                event: Event {
                    time: finish,
                    request,
                    kind: Kind::PrefillDone,
                },
            }));
            *seq += 1;
        }
        i += 1;
    }
}
#[allow(clippy::too_many_arguments)]
fn schedule_decode(
    queue: &mut Vec<usize>,
    workers: &mut [f64],
    events: &mut BinaryHeap<Reverse<Timed>>,
    seq: &mut u64,
    w: &[Request],
    cfg: &Config,
    now: f64,
    ttft: &mut Vec<f64>,
    itl: &mut Vec<f64>,
    busy: &mut f64,
) {
    let mut i = 0;
    while i < workers.len() {
        if workers[i] <= now && !queue.is_empty() {
            let request = queue.remove(0);
            let first = now + 1.0 / cfg.decode_tokens_per_second;
            let finish = now + w[request].output_tokens as f64 / cfg.decode_tokens_per_second;
            workers[i] = finish;
            *busy += finish - now;
            ttft.push(first - w[request].arrival);
            if w[request].output_tokens > 1 {
                itl.push(1.0 / cfg.decode_tokens_per_second);
            }
            events.push(Reverse(Timed {
                time: finish,
                sequence: *seq,
                event: Event {
                    time: finish,
                    request,
                    kind: Kind::DecodeDone,
                },
            }));
            *seq += 1;
        }
        i += 1;
    }
}
#[allow(clippy::too_many_arguments)]
fn schedule_decode_separate(
    queue: &mut Vec<usize>,
    workers: &mut [f64],
    events: &mut BinaryHeap<Reverse<Timed>>,
    seq: &mut u64,
    w: &[Request],
    cfg: &Config,
    now: f64,
    ttft: &mut Vec<f64>,
    itl: &mut Vec<f64>,
    busy: &mut f64,
) {
    schedule_decode(queue, workers, events, seq, w, cfg, now, ttft, itl, busy)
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
