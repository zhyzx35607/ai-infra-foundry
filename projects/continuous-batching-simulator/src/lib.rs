use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub arrival_ms: u64,
    pub prompt_tokens: u32,
    pub output_tokens: u32,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy { Fifo, Fair }

impl Policy {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s { "fifo" => Ok(Self::Fifo), "fair" => Ok(Self::Fair), _ => Err(format!("unknown policy: {s}")) }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub token_budget: u32,
    pub prefill_ms_per_token: f64,
    pub decode_ms_per_token: f64,
    pub fairness_age_ms: u64,
    pub max_requests: usize,
}
impl Default for Config {
    fn default() -> Self { Self { token_budget: 128, prefill_ms_per_token: 0.05, decode_ms_per_token: 1.0, fairness_age_ms: 100, max_requests: 100_000 } }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RequestTrace {
    pub id: u64,
    pub arrival_ms: u64,
    pub admission_ms: u64,
    pub first_token_ms: u64,
    pub completion_ms: u64,
    pub queue_wait_ms: u64,
    pub ttft_ms: u64,
    pub completion_latency_ms: u64,
    pub inter_token_latency_ms: Vec<u64>,
    pub prefill_iterations: u32,
    pub deferred_iterations: u32,
    pub preemptions: u32,
    pub deadline_missed: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Summary {
    pub policy: Policy,
    pub requests: usize,
    pub completed: usize,
    pub deadline_misses: usize,
    pub throughput_per_second: f64,
    pub mean_queue_wait_ms: f64,
    pub p95_queue_wait_ms: u64,
    pub mean_ttft_ms: f64,
    pub p95_ttft_ms: u64,
    pub mean_inter_token_latency_ms: f64,
    pub p95_inter_token_latency_ms: u64,
    pub mean_completion_latency_ms: f64,
    pub p95_completion_latency_ms: u64,
    pub traces: Vec<RequestTrace>,
}

#[derive(Clone)]
struct State { req: Request, remaining_prefill: u32, remaining_output: u32, admitted: Option<u64>, first: Option<u64>, last_token: Option<u64>, intervals: Vec<u64>, prefill_iterations: u32, deferred: u32, preemptions: u32 }

fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() { return 0; }
    sorted[((sorted.len() as f64 * p).ceil() as usize).saturating_sub(1).min(sorted.len()-1)]
}
fn mean(values: &[u64]) -> f64 { if values.is_empty() { 0.0 } else { values.iter().map(|v| *v as f64).sum::<f64>() / values.len() as f64 } }

pub fn simulate(requests: &[Request], policy: Policy, cfg: &Config) -> Result<Summary, String> {
    if cfg.token_budget == 0 || !cfg.prefill_ms_per_token.is_finite() || cfg.prefill_ms_per_token <= 0.0 || !cfg.decode_ms_per_token.is_finite() || cfg.decode_ms_per_token <= 0.0 { return Err("token budget and service rates must be positive and finite".into()); }
    if requests.len() > cfg.max_requests { return Err("request count exceeds configured limit".into()); }
    let mut ids = HashSet::new();
    for r in requests { if !ids.insert(r.id) || r.prompt_tokens == 0 || r.output_tokens == 0 || r.deadline_ms.is_some_and(|d| d < r.arrival_ms) { return Err(format!("invalid or duplicate request {}", r.id)); } }
    let mut order: Vec<usize> = (0..requests.len()).collect();
    order.sort_by_key(|&i| (requests[i].arrival_ms, requests[i].id));
    let mut states: Vec<State> = requests.iter().cloned().map(|req| State { remaining_prefill:req.prompt_tokens, remaining_output:req.output_tokens, req, admitted:None, first:None, last_token:None, intervals:Vec::new(), prefill_iterations:0, deferred:0, preemptions:0 }).collect();
    let mut waiting: Vec<usize> = Vec::new(); let mut active: Vec<usize> = Vec::new(); let mut next=0; let mut now=0u64; let mut traces=Vec::new();
    while traces.len() < requests.len() {
        if active.is_empty() && waiting.is_empty() && next < order.len() { now=now.max(requests[order[next]].arrival_ms); }
        while next < order.len() && requests[order[next]].arrival_ms <= now { waiting.push(order[next]); next+=1; }
        if policy == Policy::Fair { waiting.sort_by_key(|&i| (states[i].req.deadline_ms.unwrap_or(u64::MAX), states[i].req.arrival_ms, states[i].req.id)); }
        let mut budget=cfg.token_budget;
        // Admit all arrived requests, even when their prefill must be deferred to a later iteration.
        for &i in &waiting { if states[i].admitted.is_none() { states[i].admitted=Some(now); active.push(i); } }
        waiting.clear();
        if active.is_empty() { break; }
        let mut progressed=false; let mut next_active=Vec::new();
        for i in active.drain(..) {
            let s=&mut states[i]; let mut used=0;
            if s.remaining_prefill>0 && budget>0 { let n=s.remaining_prefill.min(budget); s.remaining_prefill-=n; budget-=n; used+=n; s.prefill_iterations+=1; }
            if s.remaining_prefill>0 { s.deferred+=1; next_active.push(i); continue; }
            // Prefill consumes budget in the current iteration; decode consumes one token per step.
            if s.remaining_output>0 && budget>0 { budget-=1; used+=1; let t=now+1; if s.first.is_none() { s.first=Some(t); } if let Some(last)=s.last_token { s.intervals.push(t-last); } s.last_token=Some(t); s.remaining_output-=1; }
            if used>0 { progressed=true; }
            if s.remaining_output==0 {
                let first=s.first.unwrap_or(now); let done=now+1; traces.push(RequestTrace { id:s.req.id, arrival_ms:s.req.arrival_ms, admission_ms:s.admitted.unwrap_or(now), first_token_ms:first, completion_ms:done, queue_wait_ms:s.admitted.unwrap_or(now)-s.req.arrival_ms, ttft_ms:first-s.req.arrival_ms, completion_latency_ms:done-s.req.arrival_ms, inter_token_latency_ms:s.intervals.clone(), prefill_iterations:s.prefill_iterations, deferred_iterations:s.deferred, preemptions:s.preemptions, deadline_missed:s.req.deadline_ms.is_some_and(|d| done>d) });
            } else { if budget==0 { s.preemptions+=1; } next_active.push(i); }
        }
        active=next_active;
        if progressed { now=now.saturating_add(1); } else if next < order.len() { now=now.max(requests[order[next]].arrival_ms); } else { return Err("scheduler made no progress; token budget cannot fit a prefill".into()); }
    }
    traces.sort_by_key(|t| t.id);
    let waits:Vec<u64>=traces.iter().map(|t|t.queue_wait_ms).collect(); let ttfts:Vec<u64>=traces.iter().map(|t|t.ttft_ms).collect(); let completions:Vec<u64>=traces.iter().map(|t|t.completion_latency_ms).collect(); let mut intervals:Vec<u64>=traces.iter().flat_map(|t|t.inter_token_latency_ms.iter().copied()).collect();
    let mut sw=waits.clone(); let mut st=ttfts.clone(); let mut sc=completions.clone(); sw.sort_unstable(); st.sort_unstable(); sc.sort_unstable(); intervals.sort_unstable();
    let elapsed=traces.iter().map(|t|t.completion_ms).max().unwrap_or(0).saturating_sub(requests.iter().map(|r|r.arrival_ms).min().unwrap_or(0));
    Ok(Summary { policy, requests:requests.len(), completed:traces.len(), deadline_misses:traces.iter().filter(|t|t.deadline_missed).count(), throughput_per_second:if elapsed==0 {0.0} else {traces.len() as f64*1000.0/elapsed as f64}, mean_queue_wait_ms:mean(&waits), p95_queue_wait_ms:percentile(&sw,0.95), mean_ttft_ms:mean(&ttfts), p95_ttft_ms:percentile(&st,0.95), mean_inter_token_latency_ms:mean(&intervals), p95_inter_token_latency_ms:percentile(&intervals,0.95), mean_completion_latency_ms:mean(&completions), p95_completion_latency_ms:percentile(&sc,0.95), traces })
}

pub fn generate(seed:u64,count:usize,arrival_gap_ms:u64)->Vec<Request> {
    let mut x=seed; let mut next=|| { x^=x<<13; x^=x>>7; x^=x<<17; x };
    (0..count).map(|i| { let prompt=4+(next()%60) as u32; let output=2+(next()%40) as u32; let arrival=(i as u64).saturating_mul(arrival_gap_ms); Request{id:i as u64,arrival_ms:arrival,prompt_tokens:prompt,output_tokens:output,deadline_ms:Some(arrival+prompt as u64+output as u64*2)} }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_budgeted_fifo_workload() {
        let reqs=vec![Request{id:1,arrival_ms:0,prompt_tokens:2,output_tokens:2,deadline_ms:Some(20)},Request{id:2,arrival_ms:0,prompt_tokens:2,output_tokens:1,deadline_ms:None}];
        let cfg=Config{token_budget:3,prefill_ms_per_token:1.0,decode_ms_per_token:1.0,..Config::default()};
        let a=simulate(&reqs,Policy::Fifo,&cfg).unwrap(); let b=simulate(&reqs,Policy::Fifo,&cfg).unwrap(); assert_eq!(a,b);
        assert_eq!(a.traces.iter().map(|t|t.id).collect::<Vec<_>>(),vec![1,2]);
        assert!(a.traces.iter().all(|t|t.prefill_iterations>=1));
        assert_eq!(a.completed,2); assert_eq!(a.deadline_misses,0);
    }
}
