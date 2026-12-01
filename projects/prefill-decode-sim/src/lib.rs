use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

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

fn quantile(xs: &[f64], q: f64) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let i = ((xs.len() - 1) as f64 * q).ceil() as usize;
    xs[i]
}
fn assign(available: &mut [f64], arrival: f64, cost: f64) -> (f64, f64) {
    let i = available
        .iter()
        .enumerate()
        .min_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(Ordering::Equal))
        .map(|x| x.0)
        .unwrap_or(0);
    let start = arrival.max(available[i]);
    let done = start + cost;
    available[i] = done;
    (start, done)
}

pub fn simulate(mut workload: Vec<Request>, cfg: &Config) -> anyhow::Result<Metrics> {
    if cfg.prefill_workers == 0
        || cfg.decode_workers == 0
        || cfg.prefill_tokens_per_second <= 0.0
        || cfg.decode_tokens_per_second <= 0.0
        || cfg.queue_capacity == 0
    {
        anyhow::bail!("worker counts, rates, and queue capacity must be positive");
    }
    workload.sort_by(|a, b| {
        a.arrival
            .partial_cmp(&b.arrival)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut prefill = vec![0.0; cfg.prefill_workers];
    let mut decode = vec![0.0; cfg.decode_workers];
    let mut waits = Vec::new();
    let mut ttfts = Vec::new();
    let mut itls = Vec::new();
    let (mut rejected, mut misses, mut completed, mut total_tokens, mut pbusy, mut dbusy, mut end) =
        (0, 0, 0, 0u64, 0.0, 0.0, 0.0f64);
    for (idx, r) in workload.iter().enumerate() {
        if r.arrival < 0.0 || !r.arrival.is_finite() || r.prompt_tokens == 0 || r.output_tokens == 0
        {
            anyhow::bail!("invalid request {}", r.id);
        }
        if idx >= cfg.queue_capacity {
            rejected += 1;
            continue;
        }
        let pcost = r.prompt_tokens as f64 / cfg.prefill_tokens_per_second;
        let (ps, pdone) = assign(&mut prefill, r.arrival, pcost);
        pbusy += pcost;
        waits.push(ps - r.arrival);
        let dcost = 1.0 / cfg.decode_tokens_per_second;
        let (ds, first) = assign(&mut decode, pdone, dcost);
        dbusy += dcost * r.output_tokens as f64;
        let done = first + dcost * (r.output_tokens.saturating_sub(1)) as f64;
        // Reserve each request's decode worker through its complete token stream.
        let worker = decode
            .iter()
            .position(|v| (*v - done).abs() < 1e-9)
            .unwrap_or(0);
        decode[worker] = done;
        dbusy += dcost * (r.output_tokens.saturating_sub(1)) as f64;
        end = end.max(done);
        total_tokens += r.output_tokens as u64;
        ttfts.push(first - r.arrival);
        if r.output_tokens > 1 {
            itls.push(dcost);
        }
        if r.deadline.is_some_and(|d| done > d) {
            misses += 1;
        } else {
            completed += 1;
        }
        let _ = ds;
    }
    waits.sort_by(f64::total_cmp);
    let makespan = end;
    Ok(Metrics {
        requests: workload.len(),
        rejected,
        deadline_misses: misses,
        completed,
        mean_queue_delay_seconds: if waits.is_empty() {
            0.0
        } else {
            waits.iter().sum::<f64>() / waits.len() as f64
        },
        p50_queue_delay_seconds: quantile(&waits, 0.5),
        p95_queue_delay_seconds: quantile(&waits, 0.95),
        mean_time_to_first_token_seconds: if ttfts.is_empty() {
            0.0
        } else {
            ttfts.iter().sum::<f64>() / ttfts.len() as f64
        },
        mean_inter_token_latency_seconds: if itls.is_empty() {
            0.0
        } else {
            itls.iter().sum::<f64>() / itls.len() as f64
        },
        tokens_per_second: if makespan > 0.0 {
            total_tokens as f64 / makespan
        } else {
            0.0
        },
        prefill_utilization: if makespan > 0.0 {
            pbusy / (makespan * cfg.prefill_workers as f64)
        } else {
            0.0
        },
        decode_utilization: if makespan > 0.0 {
            dbusy / (makespan * cfg.decode_workers as f64)
        } else {
            0.0
        },
        makespan_seconds: makespan,
        prefill_service_rate: cfg.prefill_tokens_per_second,
    })
}

pub fn generate(seed: u64, count: usize) -> Vec<Request> {
    let mut x = seed;
    (0..count)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let arrival = (i as f64) * 0.02 + ((x % 1000) as f64 / 1000.0) * 0.02;
            let prompt = 32 + (x.rotate_left(17) % 480) as u32;
            let output = 8 + (x.rotate_right(11) % 120) as u32;
            Request {
                id: format!("r{i:06}"),
                arrival,
                prompt_tokens: prompt,
                output_tokens: output,
                deadline: None,
            }
        })
        .collect()
}
