use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub schema_version: u32,
    pub id: String,
    pub arrival_ms: u64,
    pub prompt_tokens: u32,
    pub output_tokens: u32,
    #[serde(default)]
    pub tenant: Option<String>,
    #[serde(default)]
    pub slo_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Config {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    pub name: String,
    pub prefill_tokens_per_second: u64,
    pub decode_tokens_per_second: u64,
    #[serde(default = "default_batch")]
    pub max_batch_size: usize,
    #[serde(default)]
    pub batch_window_ms: u64,
    #[serde(default = "default_slo")]
    pub default_slo_ms: u64,
    #[serde(default = "default_events")]
    pub max_events: usize,
}

fn default_schema() -> u32 { SCHEMA_VERSION }
fn default_batch() -> usize { 1 }
fn default_slo() -> u64 { 1_000 }
fn default_events() -> usize { 10_000_000 }

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION { return Err(format!("unsupported config schema_version {}", self.schema_version)); }
        if self.name.trim().is_empty() { return Err("configuration name must not be empty".into()); }
        if self.prefill_tokens_per_second == 0 || self.decode_tokens_per_second == 0 { return Err("service rates must be positive".into()); }
        if self.max_batch_size == 0 || self.max_events == 0 { return Err("batch size and event limit must be positive".into()); }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RequestResult {
    pub id: String,
    pub tenant: Option<String>,
    pub arrival_ms: u64,
    pub queue_wait_ms: u64,
    pub batch_formation_ms: u64,
    pub prefill_ms: u64,
    pub decode_ms: u64,
    pub completion_ms: u64,
    pub latency_ms: u64,
    pub slo_ms: u64,
    pub slo_miss: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TenantMetrics {
    pub requests: usize,
    pub slo_misses: usize,
    pub slo_miss_rate_ppm: u64,
    pub p50_latency_ms: u64,
    pub p95_latency_ms: u64,
    pub p99_latency_ms: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ReplayResult {
    pub schema_version: u32,
    pub configuration: String,
    pub requests: Vec<RequestResult>,
    pub request_count: usize,
    pub throughput_requests_per_second_milli: u64,
    pub utilization_prefill_ppm: u64,
    pub utilization_decode_ppm: u64,
    pub p50_latency_ms: u64,
    pub p95_latency_ms: u64,
    pub p99_latency_ms: u64,
    pub slo_misses: usize,
    pub tenants: BTreeMap<String, TenantMetrics>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Event { time: u64, sequence: usize, request: usize }
impl Ord for Event {
    fn cmp(&self, other: &Self) -> Ordering { other.time.cmp(&self.time).then_with(|| other.sequence.cmp(&self.sequence)) }
}
impl PartialOrd for Event { fn partial_cmp(&self, other: &Self) -> Option<Ordering> { Some(self.cmp(other)) } }

fn service_ms(tokens: u64, rate: u64) -> Result<u64, String> {
    let numerator = tokens.checked_mul(1_000).ok_or("service duration overflow")?;
    Ok(numerator.saturating_add(rate - 1) / rate)
}

pub fn parse_trace(input: &str, max_requests: usize) -> Result<Vec<Request>, String> {
    let mut requests = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    for (line_no, line) in input.lines().enumerate() {
        if line.trim().is_empty() { continue; }
        if requests.len() >= max_requests { return Err(format!("request limit exceeded ({max_requests})")); }
        let request: Request = serde_json::from_str(line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        if request.schema_version != SCHEMA_VERSION { return Err(format!("line {}: unsupported schema_version {}", line_no + 1, request.schema_version)); }
        if request.id.trim().is_empty() || !ids.insert(request.id.clone()) { return Err(format!("line {}: request id must be non-empty and unique", line_no + 1)); }
        if request.prompt_tokens == 0 || request.output_tokens == 0 { return Err(format!("line {}: prompt_tokens and output_tokens must be positive", line_no + 1)); }
        if request.tenant.as_ref().is_some_and(|t| t.trim().is_empty()) { return Err(format!("line {}: tenant must not be empty", line_no + 1)); }
        requests.push(request);
    }
    requests.sort_by(|a, b| a.arrival_ms.cmp(&b.arrival_ms).then_with(|| a.id.cmp(&b.id)));
    Ok(requests)
}

pub fn replay(config: &Config, requests: &[Request]) -> Result<ReplayResult, String> {
    config.validate()?;
    let mut ids = std::collections::BTreeSet::new();
    for r in requests {
        if r.schema_version != SCHEMA_VERSION || r.id.trim().is_empty() || !ids.insert(r.id.as_str()) || r.prompt_tokens == 0 || r.output_tokens == 0 {
            return Err(format!("invalid request {:?}", r.id));
        }
    }
    let mut events = BinaryHeap::new();
    for (i, r) in requests.iter().enumerate() { events.push(Event { time: r.arrival_ms, sequence: i, request: i }); }
    let mut event_count = 0usize;
    let mut waiting = VecDeque::new();
    let mut results: Vec<Option<RequestResult>> = vec![None; requests.len()];
    let mut server_free = 0u64;
    let mut prefill_work = 0u64;
    let mut decode_work = 0u64;
    while !events.is_empty() || !waiting.is_empty() {
        if waiting.is_empty() {
            let first = events.pop().ok_or("event queue invariant violated")?;
            event_count += 1;
            if event_count > config.max_events { return Err(format!("event limit exceeded ({})", config.max_events)); }
            waiting.push_back(first.request);
        }
        let first_arrival = requests[*waiting.front().ok_or("waiting queue invariant violated")?].arrival_ms;
        let earliest_start = server_free.max(first_arrival);
        let cutoff = earliest_start.saturating_add(config.batch_window_ms);
        while events.peek().is_some_and(|e| e.time <= cutoff) && waiting.len() < config.max_batch_size {
            let next = events.pop().ok_or("event queue invariant violated")?;
            event_count += 1;
            if event_count > config.max_events { return Err(format!("event limit exceeded ({})", config.max_events)); }
            waiting.push_back(next.request);
        }
        let count = waiting.len().min(config.max_batch_size);
        let batch: Vec<_> = waiting.drain(..count).collect();
        let queue_free = server_free;
        let batch_end = batch.iter().map(|&i| requests[i].arrival_ms).max().unwrap_or(first_arrival);
        let service_start = if batch.len() < config.max_batch_size {
            earliest_start.saturating_add(config.batch_window_ms)
        } else {
            earliest_start.max(batch_end)
        };
        let prefill_tokens = batch.iter().try_fold(0u64, |sum, &i| sum.checked_add(u64::from(requests[i].prompt_tokens)).ok_or("prefill work overflow"))?;
        let prefill = service_ms(prefill_tokens, config.prefill_tokens_per_second)?;
        // Decode is modeled as one serial token stream on the shared decode stage.
        let decode_tokens = batch.iter().try_fold(0u64, |sum, &i| sum.checked_add(u64::from(requests[i].output_tokens)).ok_or("decode work overflow"))?;
        let decode = service_ms(decode_tokens, config.decode_tokens_per_second)?;
        let prefill_end = service_start.checked_add(prefill).ok_or("completion time overflow")?;
        let completion = prefill_end.checked_add(decode).ok_or("completion time overflow")?;
        server_free = completion;
        prefill_work = prefill_work.checked_add(prefill_tokens).ok_or("prefill work overflow")?;
        decode_work = decode_work.checked_add(decode_tokens).ok_or("decode work overflow")?;
        for &i in &batch {
            let r = &requests[i];
            let queue_ready = queue_free.max(r.arrival_ms);
            let wait = queue_ready.saturating_sub(r.arrival_ms);
            let formed = service_start.saturating_sub(queue_ready);
            let slo = r.slo_ms.unwrap_or(config.default_slo_ms);
            let latency = completion.saturating_sub(r.arrival_ms);
            results[i] = Some(RequestResult { id: r.id.clone(), tenant: r.tenant.clone(), arrival_ms: r.arrival_ms, queue_wait_ms: wait, batch_formation_ms: formed, prefill_ms: prefill, decode_ms: decode, completion_ms: completion, latency_ms: latency, slo_ms: slo, slo_miss: latency > slo });
        }
    }
    let mut output: Vec<RequestResult> = results.into_iter().map(|x| x.ok_or("request was not completed".to_string())).collect::<Result<_, _>>()?;
    output.sort_by(|a,b| a.arrival_ms.cmp(&b.arrival_ms).then_with(|| a.id.cmp(&b.id)));
    let end = output.iter().map(|r| r.completion_ms).max().unwrap_or(0);
    let start = output.iter().map(|r| r.arrival_ms).min().unwrap_or(0);
    let elapsed = end.saturating_sub(start).max(1);
    let p50 = percentile(&output, 50); let p95 = percentile(&output, 95); let p99 = percentile(&output, 99);
    let mut tenant_latencies: BTreeMap<String, Vec<&RequestResult>> = BTreeMap::new();
    for r in &output { tenant_latencies.entry(r.tenant.clone().unwrap_or_else(|| "_default".into())).or_default().push(r); }
    let tenants = tenant_latencies.into_iter().map(|(name, rows)| {
        let misses = rows.iter().filter(|r| r.slo_miss).count();
        let latencies: Vec<RequestResult> = rows.iter().map(|r| (*r).clone()).collect();
        (name, TenantMetrics { requests: rows.len(), slo_misses: misses, slo_miss_rate_ppm: (misses as u64 * 1_000_000) / rows.len() as u64, p50_latency_ms: percentile(&latencies, 50), p95_latency_ms: percentile(&latencies, 95), p99_latency_ms: percentile(&latencies, 99) })
    }).collect();
    let total_prefill_capacity = (elapsed as u128 * u128::from(config.prefill_tokens_per_second)) / 1_000;
    let total_decode_capacity = (elapsed as u128 * u128::from(config.decode_tokens_per_second)) / 1_000;
    Ok(ReplayResult { schema_version: SCHEMA_VERSION, configuration: config.name.clone(), requests: output.clone(), request_count: output.len(), throughput_requests_per_second_milli: (output.len() as u64 * 1_000_000) / elapsed, utilization_prefill_ppm: utilization(prefill_work, total_prefill_capacity), utilization_decode_ppm: utilization(decode_work, total_decode_capacity), p50_latency_ms: p50, p95_latency_ms: p95, p99_latency_ms: p99, slo_misses: output.iter().filter(|r| r.slo_miss).count(), tenants })
}

fn utilization(work: u64, capacity: u128) -> u64 { ((u128::from(work) * 1_000_000).checked_div(capacity).unwrap_or(0)).min(1_000_000) as u64 }
fn percentile(rows: &[RequestResult], percentile: usize) -> u64 {
    if rows.is_empty() { return 0; }
    let mut values: Vec<u64> = rows.iter().map(|r| r.latency_ms).collect(); values.sort_unstable();
    values[((values.len() * percentile).div_ceil(100)).saturating_sub(1).min(values.len() - 1)]
}

pub fn compare(configs: &[Config], requests: &[Request]) -> Result<Vec<ReplayResult>, String> {
    if configs.is_empty() { return Err("at least one configuration is required".into()); }
    let mut names = std::collections::BTreeSet::new();
    for c in configs { if !names.insert(c.name.as_str()) { return Err(format!("duplicate configuration name {:?}", c.name)); } }
    configs.iter().map(|c| replay(c, requests)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cfg(name: &str, rate: u64) -> Config { Config { schema_version: 1, name: name.into(), prefill_tokens_per_second: rate, decode_tokens_per_second: rate, max_batch_size: 1, batch_window_ms: 0, default_slo_ms: 100, max_events: 100 } }
    fn req(id: &str, arrival: u64) -> Request { Request { schema_version: 1, id: id.into(), arrival_ms: arrival, prompt_tokens: 10, output_tokens: 5, tenant: Some("t".into()), slo_ms: Some(100) } }
    #[test]
    fn calculated_latency_decomposition_and_reduced_capacity_queueing() {
        let fast = replay(&cfg("fast", 1_000), &[req("a", 0), req("b", 0)]).unwrap();
        assert_eq!(fast.requests[0].latency_ms, 15);
        assert_eq!(fast.requests[1].latency_ms, 30);
        for row in &fast.requests { assert_eq!(row.latency_ms, row.queue_wait_ms + row.batch_formation_ms + row.prefill_ms + row.decode_ms); }
        let slow = replay(&cfg("slow", 500), &[req("a", 0), req("b", 0)]).unwrap();
        assert!(slow.requests[1].latency_ms > fast.requests[1].latency_ms);
    }
    #[test]
    fn parsing_and_replay_are_deterministic() {
        let trace = "{\"schema_version\":1,\"id\":\"b\",\"arrival_ms\":3,\"prompt_tokens\":4,\"output_tokens\":2}\n{\"schema_version\":1,\"id\":\"a\",\"arrival_ms\":3,\"prompt_tokens\":4,\"output_tokens\":2}";
        let rows = parse_trace(trace, 10).unwrap(); let config = cfg("x", 1_000);
        assert_eq!(serde_json::to_vec(&replay(&config, &rows).unwrap()).unwrap(), serde_json::to_vec(&replay(&config, &rows).unwrap()).unwrap());
        assert_eq!(rows[0].id, "a");
    }
    #[test]
    fn bounded_events_and_invalid_rows_fail_cleanly() {
        let mut config = cfg("bounded", 1_000); config.max_events = 1;
        assert!(replay(&config, &[req("a", 0), req("b", 1)]).unwrap_err().contains("event limit"));
        assert!(parse_trace("{\"schema_version\":1,\"id\":\"x\",\"arrival_ms\":0,\"prompt_tokens\":0,\"output_tokens\":1}", 2).is_err());
    }
}
