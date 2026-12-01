use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, Write};

pub const TRACE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TraceEvent {
    pub version: u32,
    pub session_id: String,
    pub tenant_id: String,
    pub timestamp_ms: u64,
    pub tokens: Vec<u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Policy { Lru, SegmentedLru }

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum TenantMode { Isolated, Shared }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub block_size: usize,
    pub capacity_blocks: usize,
    pub policy: Policy,
    pub tenant_mode: TenantMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub trace_version: u32,
    pub block_size: usize,
    pub capacity_blocks: usize,
    pub policy: Policy,
    pub tenant_mode: TenantMode,
    pub requests: u64,
    pub input_tokens: u64,
    pub aligned_tokens: u64,
    pub cache_hits: u64,
    pub reused_tokens: u64,
    pub recomputed_tokens: u64,
    pub evictions: u64,
    pub resident_blocks: usize,
    pub peak_blocks: usize,
}

#[derive(Debug)]
pub enum SimError { Io(std::io::Error), Json(serde_json::Error), Invalid(String), Output(std::io::Error) }
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Io(e) => write!(f, "trace I/O: {e}"), Self::Json(e) => write!(f, "invalid trace JSON: {e}"), Self::Invalid(e) => f.write_str(e), Self::Output(e) => write!(f, "output I/O: {e}") }
    }
}
impl std::error::Error for SimError {}

#[derive(Clone)]
struct Entry { tenant: String, tokens: Vec<u32>, segment: u8, touched: u64 }

pub fn replay<R: BufRead>(reader: R, config: Config) -> Result<Report, SimError> {
    if config.block_size == 0 { return Err(SimError::Invalid("block_size must be positive".into())); }
    let mut entries: Vec<Entry> = Vec::new();
    let mut index: HashMap<(String, [u8; 32]), Vec<usize>> = HashMap::new();
    let mut report = Report { trace_version: TRACE_VERSION, block_size: config.block_size, capacity_blocks: config.capacity_blocks, policy: config.policy, tenant_mode: config.tenant_mode, requests: 0, input_tokens: 0, aligned_tokens: 0, cache_hits: 0, reused_tokens: 0, recomputed_tokens: 0, evictions: 0, resident_blocks: 0, peak_blocks: 0 };
    let mut clock = 0u64;
    for (line_idx, line) in reader.lines().enumerate() {
        let line = line.map_err(SimError::Io)?;
        if line.trim().is_empty() { continue; }
        let event: TraceEvent = serde_json::from_str(&line).map_err(SimError::Json)?;
        if event.version != TRACE_VERSION { return Err(SimError::Invalid(format!("line {}: unsupported trace version {}", line_idx + 1, event.version))); }
        if event.session_id.is_empty() || event.tenant_id.is_empty() { return Err(SimError::Invalid(format!("line {}: session_id and tenant_id must be nonempty", line_idx + 1))); }
        if report.requests > 0 && event.timestamp_ms < clock { return Err(SimError::Invalid(format!("line {}: timestamps must be nondecreasing", line_idx + 1))); }
        clock = event.timestamp_ms;
        report.requests += 1;
        report.input_tokens += event.tokens.len() as u64;
        let aligned_len = event.tokens.len() / config.block_size * config.block_size;
        report.aligned_tokens += aligned_len as u64;
        let mut hit_prefix = true;
        for block in event.tokens[..aligned_len].chunks_exact(config.block_size) {
            let block_vec = block.to_vec();
            let scope = match config.tenant_mode { TenantMode::Isolated => event.tenant_id.clone(), TenantMode::Shared => String::new() };
            let digest = digest(&scope, &block_vec);
            let key = (scope.clone(), digest);
            let found = index.get(&key).and_then(|candidates| candidates.iter().copied().find(|&i| entries[i].tenant == scope && entries[i].tokens == block_vec));
            if let Some(i) = found {
                report.cache_hits += 1;
                report.reused_tokens += config.block_size as u64;
                entries[i].touched = clock;
                if config.policy == Policy::SegmentedLru { entries[i].segment = 1; }
            } else {
                hit_prefix = false;
                report.recomputed_tokens += config.block_size as u64;
                if config.capacity_blocks == 0 { continue; }
                if entries.len() == config.capacity_blocks { evict_one(&mut entries, &mut index, config.policy); report.evictions += 1; }
                let i = entries.len();
                entries.push(Entry { tenant: scope.clone(), tokens: block_vec, segment: 0, touched: clock });
                index.entry(key).or_default().push(i);
                report.peak_blocks = report.peak_blocks.max(entries.len());
            }
        }
        let _ = hit_prefix;
    }
    report.resident_blocks = entries.len();
    Ok(report)
}

fn digest(tenant: &str, tokens: &[u32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"prefix-cache-sim:block:v1\0");
    h.update((tenant.len() as u64).to_be_bytes()); h.update(tenant.as_bytes());
    h.update((tokens.len() as u64).to_be_bytes());
    for token in tokens { h.update(token.to_be_bytes()); }
    h.finalize().into()
}

fn evict_one(entries: &mut Vec<Entry>, index: &mut HashMap<(String, [u8; 32]), Vec<usize>>, policy: Policy) {
    let victim = entries.iter().enumerate().min_by_key(|(_, e)| match policy { Policy::Lru => (0, e.touched), Policy::SegmentedLru => (e.segment, e.touched) }).map(|(i, _)| i).unwrap();
    let removed = entries.remove(victim);
    let key = (removed.tenant.clone(), digest(&removed.tenant, &removed.tokens));
    if let Some(ids) = index.get_mut(&key) { ids.retain(|&id| id != victim); }
    index.retain(|_, ids| {
        for id in ids.iter_mut() { if *id > victim { *id -= 1; } }
        !ids.is_empty()
    });
}

pub fn write_report<W: Write>(mut writer: W, report: &Report) -> Result<(), SimError> {
    serde_json::to_writer_pretty(&mut writer, report).map_err(|e| SimError::Invalid(e.to_string()))?;
    writer.write_all(b"\n").map_err(SimError::Output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(session: &str, tenant: &str, time: u64, tokens: &[u32]) -> TraceEvent { TraceEvent { version: 1, session_id: session.into(), tenant_id: tenant.into(), timestamp_ms: time, tokens: tokens.into() } }
    fn trace(events: &[TraceEvent]) -> Vec<u8> { events.iter().flat_map(|e| [serde_json::to_vec(e).unwrap(), vec![b'\n']].concat()).collect() }
    #[test]
    fn deterministic_prefix_reuse_and_tenant_isolation() {
        let events = [event("a", "one", 1, &[1,2,3,4,9]), event("b", "one", 2, &[1,2,3,4]), event("c", "two", 3, &[1,2,3,4])];
        let config = Config { block_size: 2, capacity_blocks: 8, policy: Policy::Lru, tenant_mode: TenantMode::Isolated };
        let a = replay(trace(&events).as_slice(), config.clone()).unwrap();
        let b = replay(trace(&events).as_slice(), config).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.cache_hits, 2);
        assert_eq!(a.reused_tokens, 4);
        assert_eq!(a.recomputed_tokens, 8);
    }
    #[test]
    fn policies_account_capacity_and_shared_tenant_hits() {
        let events = [event("a", "one", 1, &[1,2]), event("b", "two", 2, &[1,2]), event("c", "one", 3, &[3,4])];
        for policy in [Policy::Lru, Policy::SegmentedLru] {
            let report = replay(trace(&events).as_slice(), Config { block_size: 2, capacity_blocks: 1, policy, tenant_mode: TenantMode::Shared }).unwrap();
            assert_eq!(report.cache_hits, 1);
            assert_eq!(report.evictions, 1);
            assert_eq!(report.resident_blocks, 1);
        }
    }
}
