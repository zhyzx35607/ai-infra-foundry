use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const REPORT_VERSION: u32 = 1;
pub const MAX_REQUESTS: usize = 1_000_000;
const MAX_DIMENSION: u64 = 1_000_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub schema_version: u32,
    pub model: Model,
    pub workload: Workload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub name: String,
    pub layers: u64,
    pub kv_heads: u64,
    pub head_dim: u64,
    pub precision_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub requests: Vec<Request>,
    pub total_memory_bytes: u64,
    #[serde(default)]
    pub reserved_bytes: u64,
    #[serde(default)]
    pub reserved_percent_bps: u16,
    pub policy: PolicyConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    pub block_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
    #[serde(default)]
    pub shared_prefix_id: Option<String>,
    #[serde(default)]
    pub shared_prefix_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub report_version: u32,
    pub model: ModelSummary,
    pub workload: WorkloadSummary,
    pub policies: Vec<PolicyResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelSummary {
    pub name: String,
    pub bytes_per_token: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkloadSummary {
    pub request_count: usize,
    pub total_memory_bytes: u64,
    pub allocator_reserved_bytes: u64,
    pub available_bytes: u64,
    pub block_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PolicyResult {
    pub policy: String,
    pub available_bytes: u64,
    pub peak_reserved_bytes: u64,
    pub peak_payload_bytes: u64,
    pub fragmentation_bytes: u64,
    pub admitted_requests: usize,
    pub rejected_requests: usize,
    pub maximum_admissible_concurrency: usize,
    pub capacity_shortfall_bytes: u64,
    pub allocations: Vec<Allocation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Allocation {
    pub request_id: String,
    pub admitted: bool,
    pub payload_bytes: u64,
    pub reserved_bytes: u64,
    pub fragmentation_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError(pub String);
impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ValidationError {}

fn invalid(message: impl Into<String>) -> ValidationError {
    ValidationError(message.into())
}
fn checked_mul(a: u64, b: u64, what: &str) -> Result<u64, ValidationError> {
    a.checked_mul(b)
        .ok_or_else(|| invalid(format!("{what} overflows u64")))
}
fn checked_add(a: u64, b: u64, what: &str) -> Result<u64, ValidationError> {
    a.checked_add(b)
        .ok_or_else(|| invalid(format!("{what} overflows u64")))
}
fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.trim() == s && !s.chars().any(char::is_control)
}

impl Scenario {
    pub fn validate(&self) -> Result<(u64, u64), ValidationError> {
        if self.schema_version != 1 {
            return Err(invalid("schema_version must be 1"));
        }
        let m = &self.model;
        if !valid_name(&m.name)
            || [m.layers, m.kv_heads, m.head_dim, m.precision_bytes].contains(&0)
            || [m.layers, m.kv_heads, m.head_dim, m.precision_bytes]
                .iter()
                .any(|v| *v > MAX_DIMENSION)
        {
            return Err(invalid(
                "invalid model name or geometry; dimensions must be in 1..=1000000",
            ));
        }
        let bytes_per_token = checked_mul(2, m.layers, "bytes_per_token")?;
        let bytes_per_token = checked_mul(bytes_per_token, m.kv_heads, "bytes_per_token")?;
        let bytes_per_token = checked_mul(bytes_per_token, m.head_dim, "bytes_per_token")?;
        let bytes_per_token = checked_mul(bytes_per_token, m.precision_bytes, "bytes_per_token")?;
        let w = &self.workload;
        if w.requests.is_empty() || w.requests.len() > MAX_REQUESTS {
            return Err(invalid("request count out of bounds"));
        }
        if w.total_memory_bytes == 0
            || w.policy.block_tokens == 0
            || w.policy.block_tokens > MAX_DIMENSION
        {
            return Err(invalid(
                "total_memory_bytes and block_tokens must be positive and bounded",
            ));
        }
        if w.reserved_percent_bps > 10_000 {
            return Err(invalid("reserved_percent_bps must be at most 10000"));
        }
        let percent_reservation = u64::try_from(
            (u128::from(w.total_memory_bytes) * u128::from(w.reserved_percent_bps)) / 10_000,
        )
        .map_err(|_| invalid("reservation overflows u64"))?;
        let reservation = checked_add(
            w.reserved_bytes,
            percent_reservation,
            "allocator reservation",
        )?;
        if reservation > w.total_memory_bytes {
            return Err(invalid("allocator reservations exceed total memory"));
        }
        let mut ids = BTreeSet::new();
        let mut prefixes: BTreeMap<&str, u64> = BTreeMap::new();
        for r in &w.requests {
            if !valid_name(&r.id) || !ids.insert(&r.id) {
                return Err(invalid("request ids must be unique bounded names"));
            }
            let total = checked_add(r.prompt_tokens, r.generation_tokens, "request token length")?;
            if total == 0 {
                return Err(invalid(format!(
                    "request {} must have at least one token",
                    r.id
                )));
            }
            match (&r.shared_prefix_id, r.shared_prefix_tokens) {
                (None, 0) => {}
                (Some(id), tokens) if valid_name(id) && tokens > 0 && tokens <= r.prompt_tokens => {
                    if let Some(previous) = prefixes.insert(id, tokens) {
                        if previous != tokens {
                            return Err(invalid(format!(
                                "inconsistent token length for shared prefix {id}"
                            )));
                        }
                    }
                }
                _ => {
                    return Err(invalid(format!(
                        "invalid shared prefix on request {}",
                        r.id
                    )))
                }
            }
            checked_mul(total, bytes_per_token, "request payload bytes")?;
        }
        Ok((bytes_per_token, reservation))
    }
}

#[derive(Clone, Copy)]
enum AllocationPolicy {
    Contiguous,
    FixedBlock,
}

fn round_up(value: u64, unit: u64) -> Result<u64, ValidationError> {
    let rem = value % unit;
    if rem == 0 {
        Ok(value)
    } else {
        checked_add(value, unit - rem, "block-rounded token count")
    }
}

fn simulate(
    s: &Scenario,
    bytes_per_token: u64,
    reservation: u64,
    policy: AllocationPolicy,
) -> Result<PolicyResult, ValidationError> {
    let available = s.workload.total_memory_bytes - reservation;
    let mut payload_used = 0u64;
    let mut reserved_used = 0u64;
    let mut shared_payload = BTreeMap::<String, u64>::new();
    let mut shared_reserved = BTreeMap::<String, u64>::new();
    let mut allocations = Vec::with_capacity(s.workload.requests.len());
    let mut admitted = 0usize;
    let mut shortfall = 0u64;
    for request in &s.workload.requests {
        let total_tokens = checked_add(
            request.prompt_tokens,
            request.generation_tokens,
            "request token length",
        )?;
        let (own_tokens, first_shared) = match &request.shared_prefix_id {
            Some(id) if shared_payload.contains_key(id) => {
                (total_tokens - request.shared_prefix_tokens, false)
            }
            Some(_) => (total_tokens - request.shared_prefix_tokens, true),
            None => (total_tokens, false),
        };
        let own_payload = checked_mul(own_tokens, bytes_per_token, "request payload bytes")?;
        let own_reserved = match policy {
            AllocationPolicy::Contiguous => own_payload,
            AllocationPolicy::FixedBlock => checked_mul(
                round_up(own_tokens, s.workload.policy.block_tokens)?,
                bytes_per_token,
                "block reservation bytes",
            )?,
        };
        let prefix_payload = if first_shared {
            checked_mul(
                request.shared_prefix_tokens,
                bytes_per_token,
                "shared prefix payload bytes",
            )?
        } else {
            0
        };
        let prefix_reserved = if first_shared {
            match policy {
                AllocationPolicy::Contiguous => prefix_payload,
                AllocationPolicy::FixedBlock => checked_mul(
                    round_up(request.shared_prefix_tokens, s.workload.policy.block_tokens)?,
                    bytes_per_token,
                    "shared prefix reservation bytes",
                )?,
            }
        } else {
            0
        };
        let payload = checked_add(own_payload, prefix_payload, "allocation payload")?;
        let reserved = checked_add(own_reserved, prefix_reserved, "allocation reservation")?;
        let fits = reserved_used
            .checked_add(reserved)
            .is_some_and(|sum| sum <= available);
        if fits {
            reserved_used += reserved;
            payload_used = checked_add(payload_used, payload, "peak payload")?;
            admitted += 1;
            if let Some(id) = &request.shared_prefix_id {
                if first_shared {
                    shared_payload.insert(id.clone(), prefix_payload);
                    shared_reserved.insert(id.clone(), prefix_reserved);
                }
            }
        } else {
            shortfall =
                shortfall.max(reserved.saturating_sub(available.saturating_sub(reserved_used)));
        }
        allocations.push(Allocation {
            request_id: request.id.clone(),
            admitted: fits,
            payload_bytes: if fits { payload } else { 0 },
            reserved_bytes: if fits { reserved } else { 0 },
            fragmentation_bytes: if fits { reserved - payload } else { 0 },
        });
    }
    let _ = (shared_payload, shared_reserved);
    Ok(PolicyResult {
        policy: match policy {
            AllocationPolicy::Contiguous => "contiguous",
            AllocationPolicy::FixedBlock => "fixed_block",
        }
        .into(),
        available_bytes: available,
        peak_reserved_bytes: reserved_used,
        peak_payload_bytes: payload_used,
        fragmentation_bytes: reserved_used.saturating_sub(payload_used),
        admitted_requests: admitted,
        rejected_requests: s.workload.requests.len() - admitted,
        maximum_admissible_concurrency: admitted,
        capacity_shortfall_bytes: shortfall,
        allocations,
    })
}

pub fn analyze(s: &Scenario) -> Result<Report, ValidationError> {
    let (bytes_per_token, reservation) = s.validate()?;
    let available = s.workload.total_memory_bytes - reservation;
    let workload = WorkloadSummary {
        request_count: s.workload.requests.len(),
        total_memory_bytes: s.workload.total_memory_bytes,
        allocator_reserved_bytes: reservation,
        available_bytes: available,
        block_tokens: s.workload.policy.block_tokens,
    };
    Ok(Report {
        report_version: REPORT_VERSION,
        model: ModelSummary {
            name: s.model.name.clone(),
            bytes_per_token,
        },
        workload,
        policies: vec![
            simulate(
                s,
                bytes_per_token,
                reservation,
                AllocationPolicy::Contiguous,
            )?,
            simulate(
                s,
                bytes_per_token,
                reservation,
                AllocationPolicy::FixedBlock,
            )?,
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Scenario {
        Scenario {
            schema_version: 1,
            model: Model {
                name: "tiny".into(),
                layers: 2,
                kv_heads: 1,
                head_dim: 4,
                precision_bytes: 2,
            },
            workload: Workload {
                requests: vec![
                    Request {
                        id: "a".into(),
                        prompt_tokens: 3,
                        generation_tokens: 1,
                        shared_prefix_id: None,
                        shared_prefix_tokens: 0,
                    },
                    Request {
                        id: "b".into(),
                        prompt_tokens: 2,
                        generation_tokens: 1,
                        shared_prefix_id: None,
                        shared_prefix_tokens: 0,
                    },
                ],
                total_memory_bytes: 128,
                reserved_bytes: 0,
                reserved_percent_bps: 0,
                policy: PolicyConfig { block_tokens: 4 },
            },
        }
    }
    #[test]
    fn hand_calculated_cost_rounding_and_admission() {
        let mut s = fixture();
        s.workload.requests[0].prompt_tokens = 3;
        s.workload.requests[0].generation_tokens = 0;
        s.workload.requests[1].prompt_tokens = 3;
        s.workload.requests[1].generation_tokens = 0;
        let report = analyze(&s).unwrap();
        assert_eq!(report.model.bytes_per_token, 32);
        assert_eq!(report.policies[0].peak_payload_bytes, 96);
        assert_eq!(report.policies[0].admitted_requests, 1);
        let blocks = &report.policies[1];
        assert_eq!(blocks.allocations[0].reserved_bytes, 128);
        assert!(!blocks.allocations[1].admitted);
        assert_eq!(blocks.peak_payload_bytes, 96);
        assert_eq!(blocks.fragmentation_bytes, 32);
        assert_eq!(blocks.capacity_shortfall_bytes, 128);
    }
    #[test]
    fn shared_prefix_is_accounted_once_and_block_edges_are_exact() {
        let mut s = fixture();
        s.workload.requests = vec![
            Request {
                id: "a".into(),
                prompt_tokens: 4,
                generation_tokens: 0,
                shared_prefix_id: Some("p".into()),
                shared_prefix_tokens: 2,
            },
            Request {
                id: "b".into(),
                prompt_tokens: 4,
                generation_tokens: 0,
                shared_prefix_id: Some("p".into()),
                shared_prefix_tokens: 2,
            },
        ];
        s.workload.total_memory_bytes = 192;
        s.workload.policy.block_tokens = 2;
        let report = analyze(&s).unwrap();
        assert_eq!(report.policies[0].peak_payload_bytes, 192);
        assert_eq!(report.policies[1].peak_reserved_bytes, 192);
        assert_eq!(report.policies[1].maximum_admissible_concurrency, 2);
    }
    #[test]
    fn rejects_overflow_and_bad_reservations() {
        let mut s = fixture();
        s.model.layers = u64::MAX;
        assert!(analyze(&s).is_err());
        let mut s = fixture();
        s.workload.reserved_bytes = 129;
        assert!(analyze(&s).is_err());
        let mut s = fixture();
        s.workload.reserved_percent_bps = 10_001;
        assert!(analyze(&s).is_err());
    }
}
