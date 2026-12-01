use serde::{Deserialize, Serialize};
use std::fmt;

const SCHEMA_VERSION: u32 = 1;
const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_REQUESTS: usize = 100_000;
const MAX_DEVICES: usize = 1_024;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    Fp16,
    Bf16,
    Fp32,
    Int8,
    Int4,
}
impl Precision {
    fn bits(self) -> u64 {
        match self {
            Self::Fp16 | Self::Bf16 => 16,
            Self::Fp32 => 32,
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
    pub prompt_tokens: u64,
    pub generation_tokens: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Input {
    pub schema_version: u32,
    pub model: Model,
    pub precision: Precision,
    #[serde(default = "default_block")]
    pub block_tokens: u64,
    #[serde(default)]
    pub allocator_overhead_bytes_per_block: u64,
    pub devices: Vec<Device>,
    pub requests: Vec<Request>,
}
fn default_block() -> u64 {
    16
}

#[derive(Clone, Debug, Serialize)]
pub struct RequestResult {
    pub id: String,
    pub accepted: bool,
    pub device_id: Option<String>,
    pub tokens: u64,
    pub blocks: u64,
    pub cache_bytes: u64,
    pub rejection_reason: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct DeviceResult {
    pub id: String,
    pub capacity_bytes: u64,
    pub reserved_bytes: u64,
    pub usable_bytes: u64,
    pub allocated_bytes: u64,
    pub free_bytes: u64,
    pub fragmentation_bytes: u64,
    pub utilization: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub bytes_per_token: u64,
    pub block_bytes: u64,
    pub requests: Vec<RequestResult>,
    pub devices: Vec<DeviceResult>,
    pub accepted: usize,
    pub rejected: usize,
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
            Self::Overflow => write!(f, "memory calculation overflow"),
        }
    }
}
impl std::error::Error for PlannerError {}
fn mul(a: u64, b: u64) -> Result<u64, PlannerError> {
    a.checked_mul(b).ok_or(PlannerError::Overflow)
}
fn add(a: u64, b: u64) -> Result<u64, PlannerError> {
    a.checked_add(b).ok_or(PlannerError::Overflow)
}
fn ceil(a: u64, b: u64) -> Result<u64, PlannerError> {
    if b == 0 {
        return Err(PlannerError::Invalid("block size must be positive".into()));
    }
    Ok(a / b + u64::from(!a.is_multiple_of(b)))
}

/// Parse and validate a bounded schema-versioned JSON input.
///
/// # Errors
/// Returns an error when JSON is malformed, oversized, or fails schema validation.
pub fn parse_input(bytes: &[u8]) -> Result<Input, PlannerError> {
    if bytes.len() > MAX_JSON_BYTES {
        return Err(PlannerError::Invalid("JSON exceeds 8 MiB limit".into()));
    }
    let input: Input =
        serde_json::from_slice(bytes).map_err(|e| PlannerError::Invalid(format!("JSON: {e}")))?;
    validate(&input)?;
    Ok(input)
}
fn validate(i: &Input) -> Result<(), PlannerError> {
    if i.schema_version != SCHEMA_VERSION {
        return Err(PlannerError::Invalid(format!(
            "unsupported schema_version {}, expected {SCHEMA_VERSION}",
            i.schema_version
        )));
    }
    if i.model.layers == 0 || i.model.kv_heads == 0 || i.model.head_dim == 0 || i.block_tokens == 0
    {
        return Err(PlannerError::Invalid(
            "model dimensions and block_tokens must be positive".into(),
        ));
    }
    if i.devices.is_empty() || i.devices.len() > MAX_DEVICES {
        return Err(PlannerError::Invalid(
            "devices must contain 1..=1024 entries".into(),
        ));
    }
    if i.requests.len() > MAX_REQUESTS {
        return Err(PlannerError::Invalid(
            "requests exceeds 100000 entries".into(),
        ));
    }
    let mut ids = std::collections::HashSet::new();
    for d in &i.devices {
        if d.id.is_empty() || d.id.len() > 128 || !ids.insert(&d.id) {
            return Err(PlannerError::Invalid(
                "device IDs must be unique, nonempty, and at most 128 bytes".into(),
            ));
        }
        if d.reserved_bytes > d.capacity_bytes {
            return Err(PlannerError::Invalid(format!(
                "device {} reserved bytes exceed capacity",
                d.id
            )));
        }
    }
    ids.clear();
    for r in &i.requests {
        if r.id.is_empty() || r.id.len() > 128 || !ids.insert(&r.id) {
            return Err(PlannerError::Invalid(
                "request IDs must be unique, nonempty, and at most 128 bytes".into(),
            ));
        }
        if add(r.prompt_tokens, r.generation_tokens).is_err() {
            return Err(PlannerError::Overflow);
        }
    }
    Ok(())
}

/// Estimate cache footprints and deterministically place requests onto devices.
///
/// # Errors
/// Returns an error for invalid inputs or byte calculations that overflow `u64`.
pub fn plan(i: &Input) -> Result<Report, PlannerError> {
    validate(i)?;
    let elements = mul(mul(i.model.layers, i.model.kv_heads)?, i.model.head_dim)?;
    let token_bits = mul(mul(elements, 2)?, i.precision.bits())?;
    let bytes_per_token = ceil(token_bits, 8)?;
    let raw = add(
        mul(bytes_per_token, i.block_tokens)?,
        i.allocator_overhead_bytes_per_block,
    )?;
    let block_bytes = ceil(raw, 256)?
        .checked_mul(256)
        .ok_or(PlannerError::Overflow)?;
    let mut devices: Vec<DeviceResult> = i
        .devices
        .iter()
        .map(|d| DeviceResult {
            id: d.id.clone(),
            capacity_bytes: d.capacity_bytes,
            reserved_bytes: d.reserved_bytes,
            usable_bytes: d.capacity_bytes - d.reserved_bytes,
            allocated_bytes: 0,
            free_bytes: d.capacity_bytes - d.reserved_bytes,
            fragmentation_bytes: 0,
            utilization: 0.0,
        })
        .collect();
    let mut results = Vec::with_capacity(i.requests.len());
    for r in &i.requests {
        let tokens = add(r.prompt_tokens, r.generation_tokens)?;
        let blocks = ceil(tokens, i.block_tokens)?;
        let bytes = mul(blocks, block_bytes)?;
        let selected = devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.free_bytes >= bytes)
            .min_by_key(|(_, d)| (d.free_bytes - bytes, d.id.clone()))
            .map(|(n, _)| n);
        if let Some(n) = selected {
            let d = &mut devices[n];
            d.free_bytes -= bytes;
            d.allocated_bytes = add(d.allocated_bytes, bytes)?;
            results.push(RequestResult {
                id: r.id.clone(),
                accepted: true,
                device_id: Some(d.id.clone()),
                tokens,
                blocks,
                cache_bytes: bytes,
                rejection_reason: None,
            });
        } else {
            results.push(RequestResult{id:r.id.clone(),accepted:false,device_id:None,tokens,blocks,cache_bytes:bytes,rejection_reason:Some(format!("requires {bytes} bytes across {blocks} blocks, no device has sufficient contiguous free capacity"))});
        }
    }
    for d in &mut devices {
        d.fragmentation_bytes = d.free_bytes % block_bytes;
        d.utilization = if d.usable_bytes == 0 {
            0.0
        } else {
            ratio(d.allocated_bytes, d.usable_bytes)
        };
    }
    let accepted = results.iter().filter(|r| r.accepted).count();
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        bytes_per_token,
        block_bytes,
        requests: results,
        devices,
        accepted,
        rejected: i.requests.len() - accepted,
    })
}

fn ratio(numerator: u64, denominator: u64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    {
        numerator as f64 / denominator as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Input {
        Input {
            schema_version: 1,
            model: Model {
                layers: 2,
                kv_heads: 2,
                head_dim: 8,
            },
            precision: Precision::Fp16,
            block_tokens: 4,
            allocator_overhead_bytes_per_block: 0,
            devices: vec![
                Device {
                    id: "gpu0".into(),
                    capacity_bytes: 2048,
                    reserved_bytes: 0,
                },
                Device {
                    id: "gpu1".into(),
                    capacity_bytes: 1024,
                    reserved_bytes: 0,
                },
            ],
            requests: vec![
                Request {
                    id: "a".into(),
                    prompt_tokens: 5,
                    generation_tokens: 2,
                },
                Request {
                    id: "b".into(),
                    prompt_tokens: 3,
                    generation_tokens: 1,
                },
            ],
        }
    }
    #[test]
    fn heterogeneous_batch_places_deterministically_and_accounts_rounding() {
        let i = sample();
        let a = serde_json::to_value(plan(&i).unwrap()).unwrap();
        let b = serde_json::to_value(plan(&i).unwrap()).unwrap();
        assert_eq!(a, b);
        let r = plan(&i).unwrap();
        assert_eq!(r.bytes_per_token, 128);
        assert_eq!(r.block_bytes, 512);
        assert!(r.requests.iter().all(|x| x.accepted));
        assert!(r
            .devices
            .iter()
            .all(|d| d.allocated_bytes + d.reserved_bytes <= d.capacity_bytes));
    }
    #[test]
    fn rejects_overcommit_with_reason_and_bounds_parse() {
        let mut i = sample();
        i.requests.push(Request {
            id: "huge".into(),
            prompt_tokens: 1000,
            generation_tokens: 1000,
        });
        let r = plan(&i).unwrap();
        let x = r.requests.last().unwrap();
        assert!(!x.accepted);
        assert!(x.rejection_reason.as_ref().unwrap().contains("requires"));
        assert!(parse_input(&vec![b' '; MAX_JSON_BYTES + 1]).is_err());
    }
    #[test]
    fn schema_and_duplicate_ids_are_validated() {
        let mut i = sample();
        i.schema_version = 2;
        assert!(plan(&i).is_err());
        i.schema_version = 1;
        i.requests[1].id = "a".into();
        assert!(plan(&i).is_err());
    }
}
