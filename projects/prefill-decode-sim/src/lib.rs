use serde::{Deserialize, Serialize};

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
        0.0
    } else {
        xs[((xs.len() - 1) as f64 * q).ceil() as usize]
    }
}
fn earliest(v: &[f64]) -> usize {
    v.iter()
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(b.1))
        .map(|x| x.0)
        .unwrap_or(0)
}
fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

pub fn simulate(mut workload: Vec<Request>, cfg: &Config) -> anyhow::Result<Metrics> {
    if cfg.prefill_workers == 0
        || cfg.decode_workers == 0
        || !cfg.prefill_tokens_per_second.is_finite()
        || cfg.prefill_tokens_per_second <= 0.0
        || !cfg.decode_tokens_per_second.is_finite()
        || cfg.decode_tokens_per_second <= 0.0
        || cfg.queue_capacity == 0
    {
        anyhow::bail!("worker counts, rates, and queue capacity must be positive");
    }
    workload.sort_by(|a, b| {
        a.arrival
            .total_cmp(&b.arrival)
            .then_with(|| a.id.cmp(&b.id))
    });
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
    let mut p = vec![0.0; cfg.prefill_workers];
    let mut d = vec![0.0; cfg.decode_workers];
    let mut shared = vec![0.0; cfg.prefill_workers.min(cfg.decode_workers)];
    let mut last_admitted = Vec::<f64>::new();
    let (mut rejected, mut misses, mut completed) = (0, 0, 0);
    let (mut pbusy, mut dbusy, mut end, mut tokens) = (0.0_f64, 0.0_f64, 0.0_f64, 0u64);
    let mut waits = Vec::new();
    let mut ttfts = Vec::new();
    let mut itls = Vec::new();
    for r in workload.iter() {
        // Capacity bounds requests concurrently in service or waiting. Expired slots drain before arrivals.
        last_admitted.retain(|done| *done > r.arrival);
        if last_admitted.len() >= cfg.queue_capacity {
            rejected += 1;
            continue;
        }
        let pcost = r.prompt_tokens as f64 / cfg.prefill_tokens_per_second;
        let dcost = 1.0 / cfg.decode_tokens_per_second;
        let (ps, pdone, dfirst, done);
        match cfg.policy {
            Policy::Separate => {
                let pi = earliest(&p);
                ps = r.arrival.max(p[pi]);
                pdone = ps + pcost;
                p[pi] = pdone;
                let di = earliest(&d);
                let ds = pdone.max(d[di]);
                dfirst = ds + dcost;
                done = ds + dcost * r.output_tokens as f64;
                d[di] = done;
            }
            Policy::Shared => {
                let i = earliest(&shared);
                ps = r.arrival.max(shared[i]);
                pdone = ps + pcost;
                dfirst = pdone + dcost;
                done = pdone + dcost * r.output_tokens as f64;
                shared[i] = done;
            }
            Policy::LoadAware => {
                // Compare the predicted completion of each route, including its stage queue.
                let pi = earliest(&p);
                let di = earliest(&d);
                let pstart = r.arrival.max(p[pi]);
                let pfinish = pstart + pcost;
                let dstart = pfinish.max(d[di]);
                let predicted = dstart + dcost * r.output_tokens as f64;
                let si = earliest(&shared);
                let sstart = r.arrival.max(shared[si]);
                let spfinish = sstart + pcost;
                let spred = spfinish + dcost * r.output_tokens as f64;
                if spred < predicted {
                    ps = sstart;
                    pdone = spfinish;
                    dfirst = spfinish + dcost;
                    done = spred;
                    shared[si] = done;
                } else {
                    ps = pstart;
                    pdone = pfinish;
                    dfirst = dstart + dcost;
                    done = predicted;
                    p[pi] = pdone;
                    d[di] = done;
                }
            }
        }
        last_admitted.push(done);
        pbusy += pcost;
        dbusy += dcost * r.output_tokens as f64;
        waits.push(ps - r.arrival);
        ttfts.push(dfirst - r.arrival);
        if r.output_tokens > 1 {
            itls.push(dcost)
        }
        end = end.max(done);
        tokens += r.output_tokens as u64;
        if r.deadline.is_some_and(|deadline| done > deadline) {
            misses += 1
        } else {
            completed += 1
        }
        let _ = pdone;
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
