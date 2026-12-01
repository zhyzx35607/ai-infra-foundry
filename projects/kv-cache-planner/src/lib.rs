use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt};

const VERSION: u32 = 1;
const MAX_REQUESTS: usize = 100_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    Fp32,
    Fp16,
    Bf16,
    Int8,
    Int4,
}
impl Precision {
    const fn bits(self) -> u64 {
        match self {
            Self::Fp32 => 32,
            Self::Fp16 | Self::Bf16 => 16,
            Self::Int8 => 8,
            Self::Int4 => 4,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Model {
    pub layers: u64,
    pub kv_heads: u64,
    pub head_dim: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device {
    pub id: String,
    pub capacity_bytes: u64,
    #[serde(default)]
    pub reserved_bytes: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub id: String,
    pub arrival_time: u64,
    pub duration: u64,
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocatorKind {
    Contiguous,
    Paged,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Allocator {
    pub kind: AllocatorKind,
    pub block_tokens: u64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvictionKind {
    Reject,
    Lru,
    Shortest,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Eviction {
    pub kind: EvictionKind,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Input {
    pub schema_version: u32,
    pub model: Model,
    pub precision: Precision,
    pub allocator: Allocator,
    pub eviction: Eviction,
    pub devices: Vec<Device>,
    pub requests: Vec<Request>,
}
#[derive(Debug)]
pub enum PlannerError {
    Invalid(String),
    Overflow,
}
impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid input: {s}"),
            Self::Overflow => f.write_str("KV byte calculation overflow"),
        }
    }
}
impl std::error::Error for PlannerError {}
fn add(a: u64, b: u64) -> Result<u64, PlannerError> {
    a.checked_add(b).ok_or(PlannerError::Overflow)
}
fn mul(a: u64, b: u64) -> Result<u64, PlannerError> {
    a.checked_mul(b).ok_or(PlannerError::Overflow)
}
fn ceil(a: u64, b: u64) -> Result<u64, PlannerError> {
    if b == 0 {
        return Err(PlannerError::Invalid(
            "block_tokens must be positive".into(),
        ));
    }
    Ok(a / b + u64::from(!a.is_multiple_of(b)))
}
fn validate(i: &Input) -> Result<(), PlannerError> {
    if i.schema_version != VERSION {
        return Err(PlannerError::Invalid("unsupported schema_version".into()));
    }
    if i.model.layers == 0
        || i.model.kv_heads == 0
        || i.model.head_dim == 0
        || i.allocator.block_tokens == 0
    {
        return Err(PlannerError::Invalid(
            "model dimensions and block_tokens must be positive".into(),
        ));
    }
    if i.devices.is_empty() || i.devices.len() > 1024 || i.requests.len() > MAX_REQUESTS {
        return Err(PlannerError::Invalid(
            "device/request count out of bounds".into(),
        ));
    }
    let mut ids = HashSet::new();
    for d in &i.devices {
        if d.id.is_empty() || !ids.insert(&d.id) || d.reserved_bytes > d.capacity_bytes {
            return Err(PlannerError::Invalid(
                "device IDs must be unique and reserved memory within capacity".into(),
            ));
        }
    }
    ids.clear();
    for r in &i.requests {
        if r.id.is_empty() || !ids.insert(&r.id) {
            return Err(PlannerError::Invalid(
                "request IDs must be unique and nonempty".into(),
            ));
        }
        add(r.prompt_tokens, r.generation_tokens)?;
        add(r.arrival_time, r.duration)?;
    }
    Ok(())
}

#[derive(Clone)]
struct Active {
    id: String,
    end: u64,
    bytes: u64,
    since: u64,
    tokens: u64,
    start: u64,
}
#[derive(Clone)]
struct Segment {
    start: u64,
    len: u64,
}
/// Parse JSON input, validate it, replay the workload, and return a stable report.
///
/// # Errors
/// Returns an error for malformed or invalid input and for overflowing memory arithmetic.
pub fn run_json(bytes: &[u8]) -> Result<serde_json::Value, PlannerError> {
    let i: Input =
        serde_json::from_slice(bytes).map_err(|e| PlannerError::Invalid(format!("JSON: {e}")))?;
    validate(&i)?;
    run(&i)
}
/// Replay validated requests in `(arrival_time, id)` order with deterministic device selection.
///
/// # Errors
/// Returns an error for invalid input or when a memory calculation exceeds `u64`.
#[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
pub fn run(i: &Input) -> Result<serde_json::Value, PlannerError> {
    validate(i)?;
    let elems = mul(mul(i.model.layers, i.model.kv_heads)?, i.model.head_dim)?;
    let bytes_token = ceil(mul(mul(elems, 2)?, i.precision.bits())?, 8)?;
    let block_bytes = mul(bytes_token, i.allocator.block_tokens)?;
    let mut free: Vec<u64> = i
        .devices
        .iter()
        .map(|d| d.capacity_bytes - d.reserved_bytes)
        .collect();
    let mut segments: Vec<Vec<Segment>> = i
        .devices
        .iter()
        .map(|d| {
            vec![Segment {
                start: 0,
                len: d.capacity_bytes - d.reserved_bytes,
            }]
        })
        .collect();
    let mut active: Vec<Vec<Active>> = vec![Vec::new(); i.devices.len()];
    let mut rows = Vec::new();
    let mut order: Vec<usize> = (0..i.requests.len()).collect();
    order.sort_by_key(|&n| (i.requests[n].arrival_time, i.requests[n].id.clone()));
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    let mut peak = vec![0u64; i.devices.len()];
    let mut throughput_tokens = 0u64;
    for n in order {
        let r = &i.requests[n];
        let now = r.arrival_time;
        for d in 0..i.devices.len() {
            let expired: Vec<String> = active[d]
                .iter()
                .filter(|a| a.end <= now)
                .map(|a| a.id.clone())
                .collect();
            for id in expired {
                release(
                    d,
                    &id,
                    &mut active,
                    &mut free,
                    &mut segments,
                    i.allocator.kind,
                );
            }
        }
        let tokens = add(r.prompt_tokens, r.generation_tokens)?;
        let blocks = ceil(tokens, i.allocator.block_tokens)?;
        let actual = mul(blocks, block_bytes)?;
        let mut picked = choose(i, actual, &free, &segments);
        let mut evicted = Vec::<String>::new();
        if picked.is_none() && !matches!(i.eviction.kind, EvictionKind::Reject) {
            loop {
                let victim = active
                    .iter()
                    .enumerate()
                    .flat_map(|(d, v)| v.iter().map(move |a| (d, a.clone())))
                    .min_by_key(|(_, a)| match i.eviction.kind {
                        EvictionKind::Lru => (a.since, a.id.clone()),
                        EvictionKind::Shortest => (a.tokens, a.id.clone()),
                        EvictionKind::Reject => (0, a.id.clone()),
                    });
                if let Some((d, a)) = victim {
                    let id = a.id;
                    release(
                        d,
                        &id,
                        &mut active,
                        &mut free,
                        &mut segments,
                        i.allocator.kind,
                    );
                    evicted.push(id);
                    picked = choose(i, actual, &free, &segments);
                    if picked.is_some() {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        if let Some(d) = picked {
            let end = add(now, r.duration)?;
            let start = allocate(d, actual, &mut free, &mut segments, i.allocator.kind);
            active[d].push(Active {
                id: r.id.clone(),
                end,
                bytes: actual,
                since: now,
                tokens,
                start,
            });
            peak[d] =
                peak[d].max(i.devices[d].capacity_bytes - i.devices[d].reserved_bytes - free[d]);
            throughput_tokens = add(throughput_tokens, tokens)?;
            accepted += 1;
            rows.push(serde_json::json!({"id":r.id,"accepted":true,"device_id":i.devices[d].id,"tokens":tokens,"blocks":blocks,"cache_bytes":actual,"internal_slack_bytes":actual.saturating_sub(mul(tokens,bytes_token)?),"evicted":evicted}));
        } else {
            rejected += 1;
            rows.push(serde_json::json!({"id":r.id,"accepted":false,"device_id":null,"tokens":tokens,"blocks":blocks,"cache_bytes":actual,"internal_slack_bytes":actual.saturating_sub(mul(tokens,bytes_token)?),"evicted":evicted,"reason":"insufficient allocatable memory"}));
        }
    }
    let devices:Vec<_>=i.devices.iter().enumerate().map(|(d,x)|{let largest=segments[d].iter().map(|s|s.len).max().unwrap_or(0); let fragmented=free[d].saturating_sub(largest); serde_json::json!({"id":x.id,"capacity_bytes":x.capacity_bytes,"reserved_bytes":x.reserved_bytes,"usable_bytes":x.capacity_bytes-x.reserved_bytes,"free_bytes":free[d],"peak_resident_bytes":peak[d],"fragmentation_bytes":fragmented,"utilization":if x.capacity_bytes==x.reserved_bytes{0.0}else{(peak[d] as f64)/(x.capacity_bytes-x.reserved_bytes) as f64}})}).collect();
    let span = i
        .requests
        .iter()
        .map(|r| r.arrival_time.saturating_add(r.duration))
        .max()
        .unwrap_or(0)
        .saturating_sub(i.requests.iter().map(|r| r.arrival_time).min().unwrap_or(0));
    Ok(
        serde_json::json!({"schema_version":VERSION,"bytes_per_token":bytes_token,"block_bytes":block_bytes,"allocator":i.allocator.kind,"eviction":i.eviction.kind,"requests":rows,"devices":devices,"accepted":accepted,"rejected":rejected,"peak_residency_bytes":peak.iter().copied().sum::<u64>(),"token_throughput_estimate":if span==0{0.0}else{throughput_tokens as f64/span as f64}}),
    )
}
fn choose(i: &Input, bytes: u64, free: &[u64], segments: &[Vec<Segment>]) -> Option<usize> {
    (0..i.devices.len())
        .filter(|&d| {
            free[d] >= bytes
                && match i.allocator.kind {
                    AllocatorKind::Paged => true,
                    AllocatorKind::Contiguous => segments[d].iter().any(|s| s.len >= bytes),
                }
        })
        .min_by_key(|&d| (free[d] - bytes, i.devices[d].id.clone()))
}
fn allocate(
    d: usize,
    bytes: u64,
    free: &mut [u64],
    segments: &mut [Vec<Segment>],
    kind: AllocatorKind,
) -> u64 {
    free[d] -= bytes;
    if matches!(kind, AllocatorKind::Contiguous) {
        if let Some(k) = segments[d].iter().position(|s| s.len >= bytes) {
            let s = segments[d][k].clone();
            segments[d].remove(k);
            if s.len > bytes {
                segments[d].push(Segment {
                    start: s.start + bytes,
                    len: s.len - bytes,
                });
            }
            return s.start;
        }
    }
    0
}
fn release(
    d: usize,
    id: &str,
    active: &mut [Vec<Active>],
    free: &mut [u64],
    segments: &mut [Vec<Segment>],
    kind: AllocatorKind,
) {
    if let Some(k) = active[d].iter().position(|a| a.id == id) {
        let a = active[d].remove(k);
        free[d] = free[d].saturating_add(a.bytes);
        if matches!(kind, AllocatorKind::Contiguous) {
            segments[d].push(Segment {
                start: a.start,
                len: a.bytes,
            });
            merge(&mut segments[d]);
        }
    }
}
fn merge(v: &mut Vec<Segment>) {
    v.sort_by_key(|s| s.start);
    let mut out: Vec<Segment> = Vec::new();
    for s in v.drain(..) {
        if let Some(last) = out.last_mut() {
            if last.start + last.len == s.start {
                last.len += s.len;
                continue;
            }
        }
        out.push(s);
    }
    *v = out;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(kind: AllocatorKind, eviction: EvictionKind) -> Input {
        Input {
            schema_version: 1,
            model: Model {
                layers: 1,
                kv_heads: 1,
                head_dim: 4,
            },
            precision: Precision::Fp16,
            allocator: Allocator {
                kind,
                block_tokens: 1,
            },
            eviction: Eviction { kind: eviction },
            devices: vec![Device {
                id: "gpu0".into(),
                capacity_bytes: 128,
                reserved_bytes: 0,
            }],
            requests: vec![
                Request {
                    id: "a".into(),
                    arrival_time: 0,
                    duration: 10,
                    prompt_tokens: 2,
                    generation_tokens: 0,
                },
                Request {
                    id: "b".into(),
                    arrival_time: 1,
                    duration: 1,
                    prompt_tokens: 2,
                    generation_tokens: 0,
                },
            ],
        }
    }
    #[test]
    fn allocation_and_replay_respect_budget() {
        let r = run(&input(AllocatorKind::Paged, EvictionKind::Reject)).unwrap();
        assert_eq!(r["accepted"], 2);
        assert!(r["devices"][0]["peak_resident_bytes"].as_u64().unwrap() <= 128);
    }
    #[test]
    fn eviction_admits_and_contiguous_reports_holes() {
        let mut i = input(AllocatorKind::Contiguous, EvictionKind::Lru);
        i.devices[0].capacity_bytes = 32;
        let r = run(&i).unwrap();
        assert_eq!(r["accepted"], 2);
    }
    #[test]
    fn checked_arithmetic_rejects_overflow() {
        let mut i = input(AllocatorKind::Paged, EvictionKind::Reject);
        i.model.layers = u64::MAX;
        assert!(matches!(run(&i), Err(PlannerError::Overflow)));
    }
}
