use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    pub base_cost: u64,
    pub token_cost: u64,
    pub memory_per_token: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub seed: u64,
    pub requests: usize,
    pub tenants: usize,
    pub models: Vec<Model>,
    pub arrival_rate: u64,
    pub burst_every: usize,
    pub burst_size: usize,
    pub min_tokens: u32,
    pub max_tokens: u32,
    pub deadline_slack: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub policy: Policy,
    pub max_batch: usize,
    pub max_batch_tokens: u64,
    pub device_memory: u64,
    pub max_queue: usize,
    pub preemption: bool,
    pub quantum: u64,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Fifo,
    ShortestJobFirst,
    DeadlineAware,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub schema_version: u32,
    pub name: String,
    pub workload: Workload,
    pub config: Config,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TenantMetrics {
    pub completed: usize,
    pub mean_latency: f64,
    pub mean_queue_wait: f64,
    pub jain_index: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metrics {
    pub schema_version: u32,
    pub scenario: String,
    pub policy: Policy,
    pub generated: usize,
    pub completed: usize,
    pub rejected: usize,
    pub throughput_per_1000_ticks: f64,
    pub latency_p50: u64,
    pub latency_p95: u64,
    pub latency_p99: u64,
    pub deadline_misses: usize,
    pub deadline_miss_rate: f64,
    pub padding_utilization: f64,
    pub mean_queue_wait: f64,
    pub max_queue_wait: u64,
    pub fairness: f64,
    pub tenants: BTreeMap<String, TenantMetrics>,
}
#[derive(Clone, Debug)]
struct Request {
    id: usize,
    tenant: String,
    arrival: u64,
    deadline: u64,
    tokens: u32,
    cost: u64,
    memory: u64,
}
#[derive(Clone, Debug)]
struct Done {
    tenant: String,
    latency: u64,
    wait: u64,
    miss: bool,
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
}

pub fn simulate(s: &Scenario) -> Result<Metrics, String> {
    validate(s)?;
    let w = &s.workload;
    let c = &s.config;
    let mut rng = Rng(w.seed);
    let mut arrivals = Vec::with_capacity(w.requests);
    let mut t = 0u64;
    for i in 0..w.requests {
        if i > 0 {
            t = t.saturating_add(1 + rng.next() % w.arrival_rate);
        }
        if w.burst_every > 0 && i > 0 && i % w.burst_every == 0 {
            for _ in 0..w.burst_size {
                if arrivals.len() >= w.requests {
                    break;
                }
                let tok = sample_tokens(w, &mut rng);
                arrivals.push(make_req(arrivals.len(), t, w, tok));
            }
        }
        if arrivals.len() < w.requests {
            let tok = sample_tokens(w, &mut rng);
            arrivals.push(make_req(arrivals.len(), t, w, tok));
        }
    }
    arrivals.sort_by_key(|r| (r.arrival, r.id));
    let mut pending = Vec::<Request>::new();
    let mut done = Vec::<Done>::new();
    let mut idx = 0;
    let mut now = 0u64;
    let mut busy_until = 0u64;
    let mut rejected = 0;
    let mut token_work = 0u64;
    let mut padded_work = 0u64;
    while done.len() + rejected < arrivals.len() {
        while idx < arrivals.len() && arrivals[idx].arrival <= now {
            if pending.len() >= c.max_queue {
                rejected += 1;
            } else {
                pending.push(arrivals[idx].clone());
            }
            idx += 1;
        }
        if now >= busy_until && !pending.is_empty() {
            pending.sort_by(|a, b| order(a, b, c.policy));
            let mut batch = Vec::new();
            let mut max_tokens = 0u32;
            let mut memory = 0u64;
            for r in pending.iter() {
                let next_max = max_tokens.max(r.tokens);
                let need = r.memory;
                if batch.len() >= c.max_batch
                    || batch.iter().map(|x: &Request| x.tokens as u64).sum::<u64>()
                        + r.tokens as u64
                        > c.max_batch_tokens
                    || memory.saturating_add(need) > c.device_memory
                {
                    continue;
                }
                max_tokens = next_max;
                memory = memory.saturating_add(need);
                batch.push(r.clone());
            }
            if batch.is_empty() {
                return Err("no request can fit device memory or batch token limit".into());
            }
            let ids: BTreeSet<usize> = batch.iter().map(|r| r.id).collect();
            pending.retain(|r| !ids.contains(&r.id));
            let base = batch.iter().map(|r| r.cost).max().unwrap_or(1);
            let exec = base.saturating_add((batch.len() as u64).saturating_sub(1));
            let end = now.saturating_add(exec.max(1));
            for r in &batch {
                done.push(Done {
                    tenant: r.tenant.clone(),
                    latency: end.saturating_sub(r.arrival),
                    wait: now.saturating_sub(r.arrival),
                    miss: end > r.deadline,
                });
                token_work = token_work.saturating_add(r.tokens as u64);
                padded_work = padded_work.saturating_add(max_tokens as u64);
            }
            busy_until = end;
            if c.preemption && !pending.is_empty() {
                busy_until = busy_until.min(now.saturating_add(c.quantum.max(1)));
            }
            now = end;
        } else if idx < arrivals.len() {
            now = arrivals[idx].arrival.max(busy_until);
        } else if now < busy_until {
            now = busy_until;
        } else if !pending.is_empty() {
            now = now.saturating_add(1);
        }
    }
    done.sort_by_key(|d| d.latency);
    let mut lat: Vec<u64> = done.iter().map(|d| d.latency).collect();
    lat.sort_unstable();
    let makespan = arrivals
        .last()
        .map(|r| r.arrival)
        .unwrap_or(0)
        .max(now)
        .max(1);
    let misses = done.iter().filter(|d| d.miss).count();
    let waits: Vec<u64> = done.iter().map(|d| d.wait).collect();
    let mean_wait = mean_u64(&waits);
    let mut groups: BTreeMap<String, Vec<&Done>> = BTreeMap::new();
    for d in &done {
        groups.entry(d.tenant.clone()).or_default().push(d);
    }
    let tenants_count = w.tenants;
    let mut tenant_metrics = BTreeMap::new();
    let mut rates = Vec::new();
    for n in 0..tenants_count {
        let name = format!("tenant-{n:03}");
        let ds = groups.get(&name).cloned().unwrap_or_default();
        let latencies: Vec<u64> = ds.iter().map(|d| d.latency).collect();
        let waits: Vec<u64> = ds.iter().map(|d| d.wait).collect();
        let count = ds.len();
        rates.push(count as f64 / w.requests.max(1) as f64);
        tenant_metrics.insert(
            name,
            TenantMetrics {
                completed: count,
                mean_latency: mean_u64(&latencies),
                mean_queue_wait: mean_u64(&waits),
                jain_index: 0.0,
            },
        );
    }
    let fairness = jain(&rates);
    for m in tenant_metrics.values_mut() {
        m.jain_index = fairness;
    }
    Ok(Metrics {
        schema_version: 1,
        scenario: s.name.clone(),
        policy: c.policy,
        generated: arrivals.len(),
        completed: done.len(),
        rejected,
        throughput_per_1000_ticks: done.len() as f64 * 1000.0 / makespan as f64,
        latency_p50: percentile(&lat, 50),
        latency_p95: percentile(&lat, 95),
        latency_p99: percentile(&lat, 99),
        deadline_misses: misses,
        deadline_miss_rate: misses as f64 / done.len().max(1) as f64,
        padding_utilization: if padded_work == 0 {
            0.0
        } else {
            token_work as f64 / padded_work as f64
        },
        mean_queue_wait: mean_wait,
        max_queue_wait: waits.iter().copied().max().unwrap_or(0),
        fairness,
        tenants: tenant_metrics,
    })
}

fn validate(s: &Scenario) -> Result<(), String> {
    let w = &s.workload;
    let c = &s.config;
    if s.schema_version != 1 {
        return Err("unsupported scenario schema_version".into());
    }
    if w.requests == 0
        || w.tenants == 0
        || w.models.is_empty()
        || w.arrival_rate == 0
        || w.min_tokens == 0
        || w.min_tokens > w.max_tokens
    {
        return Err("invalid workload dimensions".into());
    }
    if c.max_batch == 0 || c.max_batch_tokens == 0 || c.device_memory == 0 || c.max_queue == 0 {
        return Err("batch, memory, and queue limits must be positive".into());
    }
    if w.models
        .iter()
        .any(|m| m.base_cost == 0 || m.memory_per_token == 0)
    {
        return Err("model costs and memory must be positive".into());
    }
    Ok(())
}
fn sample_tokens(w: &Workload, r: &mut Rng) -> u32 {
    w.min_tokens + (r.next() % (u64::from(w.max_tokens - w.min_tokens) + 1)) as u32
}
fn make_req(id: usize, arrival: u64, w: &Workload, tokens: u32) -> Request {
    let model = &w.models[(id + (id as u64 ^ w.seed) as usize) % w.models.len()];
    let cost = model
        .base_cost
        .saturating_add(model.token_cost.saturating_mul(tokens as u64));
    Request {
        id,
        tenant: format!("tenant-{:03}", id % w.tenants),
        arrival,
        deadline: arrival
            .saturating_add(w.deadline_slack)
            .saturating_add(cost),
        tokens,
        cost,
        memory: model.memory_per_token.saturating_mul(tokens as u64),
    }
}
fn order(a: &Request, b: &Request, p: Policy) -> std::cmp::Ordering {
    match p {
        Policy::Fifo => a.arrival.cmp(&b.arrival).then(a.id.cmp(&b.id)),
        Policy::ShortestJobFirst => a
            .cost
            .cmp(&b.cost)
            .then(a.arrival.cmp(&b.arrival))
            .then(a.id.cmp(&b.id)),
        Policy::DeadlineAware => a
            .deadline
            .cmp(&b.deadline)
            .then(a.cost.cmp(&b.cost))
            .then(a.id.cmp(&b.id)),
    }
}
fn mean_u64(v: &[u64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<u64>() as f64 / v.len() as f64
    }
}
fn percentile(v: &[u64], p: usize) -> u64 {
    if v.is_empty() {
        0
    } else {
        v[((v.len() - 1) * p).div_ceil(100)]
    }
}
fn jain(v: &[f64]) -> f64 {
    let sum: f64 = v.iter().sum();
    let squares: f64 = v.iter().map(|x| x * x).sum();
    if squares == 0.0 {
        0.0
    } else {
        sum * sum / (v.len() as f64 * squares)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario() -> Scenario {
        Scenario {
            schema_version: 1,
            name: "test".into(),
            workload: Workload {
                seed: 42,
                requests: 40,
                tenants: 4,
                models: vec![
                    Model {
                        name: "small".into(),
                        base_cost: 2,
                        token_cost: 1,
                        memory_per_token: 2,
                    },
                    Model {
                        name: "large".into(),
                        base_cost: 5,
                        token_cost: 2,
                        memory_per_token: 3,
                    },
                ],
                arrival_rate: 2,
                burst_every: 8,
                burst_size: 4,
                min_tokens: 1,
                max_tokens: 12,
                deadline_slack: 30,
            },
            config: Config {
                policy: Policy::DeadlineAware,
                max_batch: 8,
                max_batch_tokens: 64,
                device_memory: 256,
                max_queue: 100,
                preemption: false,
                quantum: 5,
            },
        }
    }
    #[test]
    fn seeded_run_is_repeatable_and_reports_metrics() {
        let a = serde_json::to_vec(&simulate(&scenario()).unwrap()).unwrap();
        let b = serde_json::to_vec(&simulate(&scenario()).unwrap()).unwrap();
        assert_eq!(a, b);
        let m: Metrics = serde_json::from_slice(&a).unwrap();
        assert_eq!(m.completed, 40);
        assert!(m.fairness > 0.0);
        assert!(m.padding_utilization > 0.0);
        assert!(m.latency_p99 >= m.latency_p50);
    }
    #[test]
    fn invalid_memory_is_rejected() {
        let mut s = scenario();
        s.config.device_memory = 1;
        assert!(simulate(&s).is_err());
    }
}
