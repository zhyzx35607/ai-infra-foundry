//! Deterministic simulator for reusable, token-aligned prompt blocks.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};

pub const TRACE_VERSION: u32 = 1;

/// One request. Only complete blocks from the beginning of `tokens` are cacheable.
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
pub enum Policy {
    Lru,
    SegmentedLru,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum TenantMode {
    Isolated,
    Shared,
}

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
pub enum SimError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
    Output(std::io::Error),
}
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "trace I/O: {e}"),
            Self::Json(e) => write!(f, "invalid trace JSON: {e}"),
            Self::Invalid(e) => f.write_str(e),
            Self::Output(e) => write!(f, "output I/O: {e}"),
        }
    }
}
impl std::error::Error for SimError {}

#[derive(Debug)]
struct Entry {
    scope: String,
    tokens: Vec<u32>,
    protected: bool,
}
#[derive(Debug)]
struct Cache {
    entries: Vec<Option<Entry>>,
    free: Vec<usize>,
    index: HashMap<(String, [u8; 32]), Vec<usize>>,
    probationary: VecDeque<usize>,
    protected: VecDeque<usize>,
    policy: Policy,
    capacity: usize,
}

impl Cache {
    fn new(capacity: usize, policy: Policy) -> Self {
        Self {
            entries: Vec::new(),
            free: Vec::new(),
            index: HashMap::new(),
            probationary: VecDeque::new(),
            protected: VecDeque::new(),
            policy,
            capacity,
        }
    }
    fn touch_queue(queue: &mut VecDeque<usize>, id: usize) {
        if let Some(pos) = queue.iter().position(|&candidate| candidate == id) {
            queue.remove(pos);
        }
        queue.push_back(id);
    }
    fn get(&mut self, tenant: &str, tokens: &[u32]) -> bool {
        let digest = digest(tenant, tokens);
        let key = (tenant.to_owned(), digest);
        let id = self.index.get(&key).and_then(|ids| {
            ids.iter().copied().find(|&id| {
                self.entries
                    .get(id)
                    .and_then(Option::as_ref)
                    .is_some_and(|entry| entry.scope == tenant && entry.tokens == tokens)
            })
        });
        let Some(id) = id else {
            return false;
        };
        if self.policy == Policy::Lru {
            Self::touch_queue(&mut self.probationary, id);
        } else {
            let was_protected = self.entries[id].as_ref().unwrap().protected;
            if was_protected {
                Self::touch_queue(&mut self.protected, id);
            } else {
                self.probationary.retain(|&candidate| candidate != id);
                self.entries[id].as_mut().unwrap().protected = true;
                self.protected.push_back(id);
                // Keep the protected segment bounded to half of resident capacity.
                let protected_limit = self.capacity / 2;
                while self.protected.len() > protected_limit {
                    let demoted = self.protected.pop_front().unwrap();
                    self.entries[demoted].as_mut().unwrap().protected = false;
                    self.probationary.push_back(demoted);
                }
            }
        }
        true
    }
    fn insert(&mut self, tenant: String, tokens: Vec<u32>) -> bool {
        if self.capacity == 0 {
            return false;
        }
        let evicted = self.entries.iter().filter(|entry| entry.is_some()).count() == self.capacity;
        if evicted {
            self.evict_one();
        }
        let id = self.free.pop().unwrap_or(self.entries.len());
        let key = (tenant.clone(), digest(&tenant, &tokens));
        self.index.entry(key).or_default().push(id);
        let entry = Some(Entry {
            scope: tenant,
            tokens,
            protected: false,
        });
        if id == self.entries.len() {
            self.entries.push(entry);
        } else {
            self.entries[id] = entry;
        }
        self.probationary.push_back(id);
        evicted
    }
    fn evict_one(&mut self) {
        let victim = if self.policy == Policy::SegmentedLru && !self.probationary.is_empty() {
            self.probationary.pop_front().unwrap()
        } else if !self.probationary.is_empty() {
            self.probationary.pop_front().unwrap()
        } else {
            self.protected.pop_front().unwrap()
        };
        let entry = self.entries[victim]
            .take()
            .expect("queued cache entry is resident");
        let key = (entry.scope.clone(), digest(&entry.scope, &entry.tokens));
        if let Some(ids) = self.index.get_mut(&key) {
            ids.retain(|&id| id != victim);
            if ids.is_empty() {
                self.index.remove(&key);
            }
        }
        self.free.push(victim);
    }
    fn resident(&self) -> usize {
        self.entries.iter().filter(|entry| entry.is_some()).count()
    }
}

/// Replay JSONL trace events in file order. Timestamps must be nondecreasing.
pub fn replay<R: BufRead>(reader: R, config: Config) -> Result<Report, SimError> {
    if config.block_size == 0 {
        return Err(SimError::Invalid("block_size must be positive".into()));
    }
    let mut cache = Cache::new(config.capacity_blocks, config.policy);
    let mut report = Report {
        trace_version: TRACE_VERSION,
        block_size: config.block_size,
        capacity_blocks: config.capacity_blocks,
        policy: config.policy,
        tenant_mode: config.tenant_mode,
        requests: 0,
        input_tokens: 0,
        aligned_tokens: 0,
        cache_hits: 0,
        reused_tokens: 0,
        recomputed_tokens: 0,
        evictions: 0,
        resident_blocks: 0,
        peak_blocks: 0,
    };
    let mut last_timestamp = None;
    for (line_idx, line) in reader.lines().enumerate() {
        let line = line.map_err(SimError::Io)?;
        if line.trim().is_empty() {
            continue;
        }
        let event: TraceEvent = serde_json::from_str(&line).map_err(SimError::Json)?;
        if event.version != TRACE_VERSION {
            return Err(SimError::Invalid(format!(
                "line {}: unsupported trace version {}",
                line_idx + 1,
                event.version
            )));
        }
        if event.session_id.is_empty() || event.tenant_id.is_empty() {
            return Err(SimError::Invalid(format!(
                "line {}: session_id and tenant_id must be nonempty",
                line_idx + 1
            )));
        }
        if last_timestamp.is_some_and(|last| event.timestamp_ms < last) {
            return Err(SimError::Invalid(format!(
                "line {}: timestamps must be nondecreasing",
                line_idx + 1
            )));
        }
        last_timestamp = Some(event.timestamp_ms);
        report.requests += 1;
        report.input_tokens += event.tokens.len() as u64;
        let aligned = event.tokens.len() / config.block_size * config.block_size;
        report.aligned_tokens += aligned as u64;
        let scope = if config.tenant_mode == TenantMode::Isolated {
            event.tenant_id
        } else {
            String::new()
        };
        for block in event.tokens[..aligned].chunks_exact(config.block_size) {
            if cache.get(&scope, block) {
                report.cache_hits += 1;
                report.reused_tokens += config.block_size as u64;
            } else {
                report.recomputed_tokens += config.block_size as u64;
                if cache.insert(scope.clone(), block.to_vec()) {
                    report.evictions += 1;
                }
                report.peak_blocks = report.peak_blocks.max(cache.resident());
            }
        }
    }
    report.resident_blocks = cache.resident();
    Ok(report)
}

fn digest(tenant: &str, tokens: &[u32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"prefix-cache-sim:block:v1\0");
    h.update((tenant.len() as u64).to_be_bytes());
    h.update(tenant.as_bytes());
    h.update((tokens.len() as u64).to_be_bytes());
    for token in tokens {
        h.update(token.to_be_bytes());
    }
    h.finalize().into()
}

pub fn write_report<W: Write>(mut writer: W, report: &Report) -> Result<(), SimError> {
    serde_json::to_writer_pretty(&mut writer, report)
        .map_err(|e| SimError::Invalid(e.to_string()))?;
    writer.write_all(b"\n").map_err(SimError::Output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(session: &str, tenant: &str, time: u64, tokens: &[u32]) -> TraceEvent {
        TraceEvent {
            version: TRACE_VERSION,
            session_id: session.into(),
            tenant_id: tenant.into(),
            timestamp_ms: time,
            tokens: tokens.into(),
        }
    }
    fn trace(events: &[TraceEvent]) -> Vec<u8> {
        events
            .iter()
            .flat_map(|e| [serde_json::to_vec(e).unwrap(), vec![b'\n']].concat())
            .collect()
    }
    fn config(capacity_blocks: usize, policy: Policy, tenant_mode: TenantMode) -> Config {
        Config {
            block_size: 2,
            capacity_blocks,
            policy,
            tenant_mode,
        }
    }

    #[test]
    fn aligned_content_reuse_is_deterministic_and_tenant_scoped() {
        let events = [
            event("a", "one", 1, &[1, 2, 3, 4, 9]),
            event("b", "one", 2, &[1, 2, 3, 4]),
            event("c", "two", 3, &[1, 2, 3, 4]),
        ];
        let input = trace(&events);
        let a = replay(
            input.as_slice(),
            config(8, Policy::Lru, TenantMode::Isolated),
        )
        .unwrap();
        let b = replay(
            input.as_slice(),
            config(8, Policy::Lru, TenantMode::Isolated),
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(
            (a.cache_hits, a.reused_tokens, a.recomputed_tokens),
            (2, 4, 8)
        );
        assert_eq!(a.aligned_tokens, 12);
    }

    #[test]
    fn both_policies_enforce_capacity_and_shared_mode_allows_cross_tenant_reuse() {
        let events = [
            event("a", "one", 1, &[1, 2]),
            event("b", "two", 2, &[1, 2]),
            event("c", "one", 3, &[3, 4]),
        ];
        for policy in [Policy::Lru, Policy::SegmentedLru] {
            let isolated = replay(
                trace(&events).as_slice(),
                config(1, policy, TenantMode::Isolated),
            )
            .unwrap();
            assert_eq!(
                (
                    isolated.cache_hits,
                    isolated.evictions,
                    isolated.resident_blocks
                ),
                (0, 2, 1)
            );
            let shared = replay(
                trace(&events).as_slice(),
                config(1, policy, TenantMode::Shared),
            )
            .unwrap();
            assert_eq!(
                (shared.cache_hits, shared.evictions, shared.resident_blocks),
                (1, 1, 1)
            );
        }
    }

    #[test]
    fn zero_capacity_and_out_of_order_traces_are_handled_explicitly() {
        let events = [event("a", "t", 2, &[1, 2]), event("b", "t", 1, &[1, 2])];
        assert!(replay(
            trace(&events).as_slice(),
            config(1, Policy::Lru, TenantMode::Shared)
        )
        .is_err());
        let report = replay(
            trace(&events[..1]).as_slice(),
            config(0, Policy::Lru, TenantMode::Shared),
        )
        .unwrap();
        assert_eq!(
            (
                report.recomputed_tokens,
                report.evictions,
                report.resident_blocks
            ),
            (2, 0, 0)
        );
    }
}
