use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub arrival_ms: u64,
    pub prompt_tokens: u32,
    pub output_tokens: u32,
    pub deadline_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    pub step_token_budget: u32,
    pub max_prefill_tokens: u32,
    pub max_active_requests: usize,
    pub prefill_chunk_tokens: u32,
    pub prefill_ms_per_token: f64,
    pub decode_ms_per_token: f64,
    pub max_wait_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub seed: u64,
    pub requests: Vec<Request>,
    pub policies: Vec<Policy>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Metrics {
    pub policy: String,
    pub requests: usize,
    pub completed: usize,
    pub throughput_tokens_per_second: f64,
    pub queue_delay_ms: Percentiles,
    pub utilization: f64,
    pub deadline_misses: usize,
    pub starvation_count: usize,
    pub generated_tokens: u64,
    pub scheduled_tokens: u64,
    pub makespan_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Percentiles { pub p50: f64, pub p95: f64, pub p99: f64 }

#[derive(Clone)]
struct Active { request: Request, prefilled: u32, generated: u32, first_service: Option<u64>, last_service: u64 }

pub fn simulate(requests: &[Request], policy: &Policy) -> Result<Metrics, String> {
    validate(requests, policy)?;
    let mut arrivals = requests.to_vec();
    arrivals.sort_by(|a, b| a.arrival_ms.cmp(&b.arrival_ms).then(a.id.cmp(&b.id)));
    let mut pending = Vec::<Request>::new();
    let mut active = Vec::<Active>::new();
    let (mut cursor, mut now, mut scheduled, mut busy_ms) = (0usize, 0u64, 0u64, 0.0);
    let mut delays = BTreeMap::<u64, u64>::new();
    let mut completions = Vec::<(u64, bool, u32)>::new();
    loop {
        while cursor < arrivals.len() && arrivals[cursor].arrival_ms <= now {
            pending.push(arrivals[cursor].clone()); cursor += 1;
        }
        while active.len() < policy.max_active_requests && !pending.is_empty() {
            let request = pending.remove(0);
            active.push(Active { request, prefilled: 0, generated: 0, first_service: None, last_service: now });
        }
        if active.is_empty() && pending.is_empty() && cursor == arrivals.len() { break; }
        if active.is_empty() { now = arrivals[cursor].arrival_ms; continue; }
        let mut budget = policy.step_token_budget;
        let mut prefill_budget = policy.max_prefill_tokens;
        let mut progressed = false;
        for item in &mut active {
            if budget == 0 { break; }
            let remaining = item.request.prompt_tokens - item.prefilled;
            if remaining > 0 && prefill_budget > 0 {
                let n = remaining.min(policy.prefill_chunk_tokens).min(prefill_budget).min(budget);
                if n > 0 {
                    item.prefilled += n; budget -= n; prefill_budget -= n; scheduled += n as u64;
                    let duration = (n as f64 * policy.prefill_ms_per_token).ceil() as u64;
                    now = now.saturating_add(duration); busy_ms += duration as f64;
                    item.first_service.get_or_insert(now); item.last_service = now; progressed = true;
                }
            } else if remaining == 0 && item.generated < item.request.output_tokens {
                item.generated += 1; budget -= 1; scheduled += 1;
                let duration = policy.decode_ms_per_token.ceil() as u64;
                now = now.saturating_add(duration); busy_ms += duration as f64;
                item.first_service.get_or_insert(now); item.last_service = now; progressed = true;
            }
        }
        let mut index = 0;
        while index < active.len() {
            if active[index].generated == active[index].request.output_tokens {
                let item = active.remove(index);
                let first = item.first_service.unwrap_or(item.request.arrival_ms);
                *delays.entry(first.saturating_sub(item.request.arrival_ms)).or_default() += 1;
                completions.push((now, now > item.request.deadline_ms, item.generated));
                if !pending.is_empty() {
                    let request = pending.remove(0);
                    active.push(Active { request, prefilled: 0, generated: 0, first_service: None, last_service: now });
                }
            } else { index += 1; }
        }
        if !progressed {
            if cursor < arrivals.len() && arrivals[cursor].arrival_ms > now { now = arrivals[cursor].arrival_ms; }
            else if !active.is_empty() { return Err("policy cannot make progress under configured budgets".into()); }
        }
    }
    let mut delay_values = Vec::new();
    for (delay, count) in delays { delay_values.extend(std::iter::repeat_n(delay, count as usize)); }
    let makespan = now as f64;
    let generated = completions.iter().map(|c| c.2 as u64).sum::<u64>();
    let finished = completions.len();
    let misses = completions.iter().filter(|c| c.1).count();
    Ok(Metrics { policy: policy.name.clone(), requests: requests.len(), completed: finished,
        throughput_tokens_per_second: if makespan > 0.0 { generated as f64 * 1000.0 / makespan } else { 0.0 },
        queue_delay_ms: Percentiles { p50: percentile(&delay_values, 0.50), p95: percentile(&delay_values, 0.95), p99: percentile(&delay_values, 0.99) },
        utilization: if makespan > 0.0 { (busy_ms / makespan).min(1.0) } else { 0.0 }, deadline_misses: misses,
        starvation_count: active.iter().filter(|a| now.saturating_sub(a.last_service) > policy.max_wait_ms).count(),
        generated_tokens: generated, scheduled_tokens: scheduled, makespan_ms: makespan })
}

fn percentile(values: &[u64], p: f64) -> f64 {
    if values.is_empty() { return 0.0; }
    values[((values.len() as f64 * p).ceil() as usize).saturating_sub(1).min(values.len() - 1)] as f64
}

fn validate(requests: &[Request], policy: &Policy) -> Result<(), String> {
    if policy.step_token_budget == 0 || policy.max_prefill_tokens == 0 || policy.max_active_requests == 0 || policy.prefill_chunk_tokens == 0 || policy.decode_ms_per_token <= 0.0 || policy.prefill_ms_per_token < 0.0 || !policy.decode_ms_per_token.is_finite() || !policy.prefill_ms_per_token.is_finite() { return Err("invalid policy limits or timing".into()); }
    let mut ids = std::collections::HashSet::new();
    for r in requests { if r.id.is_empty() || !ids.insert(&r.id) || r.prompt_tokens == 0 || r.output_tokens == 0 || r.deadline_ms < r.arrival_ms { return Err("requests need unique ids, positive token lengths, and deadlines at or after arrival".into()); } }
    Ok(())
}

pub fn generated_workload(seed: u64, count: usize) -> Vec<Request> {
    let mut state = seed;
    (0..count).map(|i| { state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let arrival_ms = (i as u64 * 7) + ((state >> 32) % 5);
        let prompt_tokens = 8 + ((state >> 8) % 25) as u32;
        let output_tokens = 4 + ((state >> 16) % 16) as u32;
        Request { id: format!("r{i}"), arrival_ms, prompt_tokens, output_tokens, deadline_ms: arrival_ms + 180 }
    }).collect()
}

pub fn builtin() -> Workload {
    Workload { seed: 678, requests: generated_workload(678, 16), policies: vec![
        Policy { name: "balanced".into(), step_token_budget: 32, max_prefill_tokens: 24, max_active_requests: 4, prefill_chunk_tokens: 8, prefill_ms_per_token: 0.3, decode_ms_per_token: 1.0, max_wait_ms: 40 },
        Policy { name: "decode-priority".into(), step_token_budget: 32, max_prefill_tokens: 8, max_active_requests: 4, prefill_chunk_tokens: 4, prefill_ms_per_token: 0.3, decode_ms_per_token: 1.0, max_wait_ms: 40 },
    ] }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn policy() -> Policy { Policy { name:"test".into(), step_token_budget:4, max_prefill_tokens:2, max_active_requests:1, prefill_chunk_tokens:2, prefill_ms_per_token:1.0, decode_ms_per_token:1.0, max_wait_ms:2 } }
    #[test] fn hand_calculated_single_request() {
        let r = Request { id:"a".into(), arrival_ms:0, prompt_tokens:2, output_tokens:2, deadline_ms:20 };
        let m=simulate(&[r], &policy()).unwrap();
        assert_eq!(m.completed,1); assert_eq!(m.generated_tokens,2); assert_eq!(m.scheduled_tokens,4);
        assert_eq!(m.makespan_ms,4.0); assert_eq!(m.deadline_misses,0); assert_eq!(m.queue_delay_ms.p50,2.0);
    }
    #[test] fn seeded_workload_is_repeatable_and_budget_accounting_holds() {
        let w=builtin(); let a=simulate(&w.requests,&w.policies[0]).unwrap(); let b=simulate(&w.requests,&w.policies[0]).unwrap();
        assert_eq!(serde_json::to_string(&a).unwrap(),serde_json::to_string(&b).unwrap()); assert!(a.scheduled_tokens >= a.generated_tokens);
    }
    #[test] fn rejects_invalid_capacity() { let mut p=policy(); p.step_token_budget=0; assert!(simulate(&[],&p).is_err()); }
}
