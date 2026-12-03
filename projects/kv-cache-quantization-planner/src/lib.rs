use serde::{Deserialize, Serialize};
use std::fmt;

/// Storage precision used for both key and value tensors.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    Fp32,
    Fp16,
    Bf16,
    Int8,
    Int4,
}

impl Precision {
    #[must_use]
    pub const fn bits(self) -> u64 {
        match self {
            Self::Fp32 => 32,
            Self::Fp16 | Self::Bf16 => 16,
            Self::Int8 => 8,
            Self::Int4 => 4,
        }
    }

    const fn uses_quantization_metadata(self) -> bool {
        matches!(self, Self::Int8 | Self::Int4)
    }
}

/// Format-level normalized MSE assumptions. Values are tunable in input JSON.
///
/// These are comparison proxies, not measured model error. The defaults retain
/// the project's representative values while allowing users to replace them
/// with values from a calibration study.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct ErrorProxyConfig {
    pub fp32_normalized_mse: f64,
    pub fp16_normalized_mse: f64,
    pub bf16_normalized_mse: f64,
    pub int8_normalized_mse: f64,
    pub int4_normalized_mse: f64,
}

impl Default for ErrorProxyConfig {
    fn default() -> Self {
        Self {
            fp32_normalized_mse: 0.0,
            fp16_normalized_mse: 0.000_000_03,
            bf16_normalized_mse: 0.000_000_3,
            int8_normalized_mse: 0.0013,
            int4_normalized_mse: 0.021,
        }
    }
}

impl ErrorProxyConfig {
    const fn normalized_mse(&self, precision: Precision) -> f64 {
        match precision {
            Precision::Fp32 => self.fp32_normalized_mse,
            Precision::Fp16 => self.fp16_normalized_mse,
            Precision::Bf16 => self.bf16_normalized_mse,
            Precision::Int8 => self.int8_normalized_mse,
            Precision::Int4 => self.int4_normalized_mse,
        }
    }

    fn validate(&self) -> Result<(), Error> {
        let values = [
            self.fp32_normalized_mse,
            self.fp16_normalized_mse,
            self.bf16_normalized_mse,
            self.int8_normalized_mse,
            self.int4_normalized_mse,
        ];
        if values
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err(Error(
                "normalized MSE proxies must be finite and non-negative".into(),
            ));
        }
        Ok(())
    }
}

/// Model and serving dimensions for one dense decoder KV cache.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Workload {
    pub layers: u64,
    pub batch: u64,
    pub sequence: u64,
    pub kv_heads: u64,
    pub head_dim: u64,
    pub precision: Precision,
    #[serde(default = "default_block")]
    pub block_tokens: u64,
    #[serde(default = "default_group")]
    pub quant_group_size: u64,
}

const fn default_block() -> u64 {
    16
}

const fn default_group() -> u64 {
    64
}

/// Device memory capacity and the portion reserved for other allocations.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Hardware {
    pub capacity_bytes: u64,
    #[serde(default)]
    pub reserved_bytes: u64,
}

/// Complete estimator input. Missing `error_proxy` uses documented defaults.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Input {
    pub workload: Workload,
    pub hardware: Hardware,
    #[serde(default)]
    pub error_proxy: ErrorProxyConfig,
}

/// Storage and format-level error summary for an input workload.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub report_version: u32,
    pub input: Input,
    /// Payload bytes for exactly the requested sequence, without block padding.
    pub logical_cache_bytes: u64,
    /// Payload bytes after block rounding, excluding quantization metadata.
    pub tensor_bytes: u64,
    /// Bytes for per-group FP32 scale and FP32 zero-point metadata.
    pub metadata_bytes: u64,
    /// Payload padding from rounding the sequence up to full allocation blocks.
    pub block_waste_bytes: u64,
    /// Payload plus quantization metadata after block rounding.
    pub allocated_cache_bytes: u64,
    /// Total allocation divided by stored payload values, including metadata.
    pub bits_per_value_effective: f64,
    /// Allocation for one batch item at the configured sequence length.
    pub allocated_bytes_per_request: u64,
    /// Extra allocation triggered by appending exactly one token to this sequence.
    pub next_token_growth_bytes: u64,
    /// FP16 payload allocation with the same block rounding and no metadata.
    pub fp16_baseline_bytes: u64,
    pub savings_vs_fp16_bytes: i64,
    pub savings_vs_fp16_fraction: f64,
    pub normalized_mse_proxy: f64,
    pub normalized_rmse_proxy: f64,
    pub capacity_bytes: u64,
    pub available_bytes: u64,
    pub fits: bool,
    pub assumptions: Vec<&'static str>,
}

#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn mul(values: &[u64]) -> Result<u64, Error> {
    values.iter().try_fold(1_u64, |value, factor| {
        value
            .checked_mul(*factor)
            .ok_or_else(|| Error("byte calculation overflow".into()))
    })
}

fn add(left: u64, right: u64) -> Result<u64, Error> {
    left.checked_add(right)
        .ok_or_else(|| Error("byte calculation overflow".into()))
}

fn bytes_for_vectors(
    vectors: u64,
    values_per_vector: u64,
    bits_per_value: u64,
) -> Result<u64, Error> {
    let vector_bits = mul(&[values_per_vector, bits_per_value])?;
    let vector_bytes = add(vector_bits, 7)? / 8;
    mul(&[vectors, vector_bytes])
}

fn allocation_for_tokens(workload: &Workload, tokens: u64) -> Result<u64, Error> {
    let vectors = mul(&[
        2,
        workload.layers,
        workload.batch,
        tokens,
        workload.kv_heads,
    ])?;
    let payload_bytes = bytes_for_vectors(vectors, workload.head_dim, workload.precision.bits())?;
    let metadata_bytes = if workload.precision.uses_quantization_metadata() {
        let groups_per_vector = workload.head_dim.div_ceil(workload.quant_group_size);
        let groups = mul(&[vectors, groups_per_vector])?;
        // One FP32 scale and one FP32 zero point are stored per group.
        mul(&[groups, 8])?
    } else {
        0
    };
    add(payload_bytes, metadata_bytes)
}

struct StorageEstimate {
    logical_cache_bytes: u64,
    tensor_bytes: u64,
    metadata_bytes: u64,
    block_waste_bytes: u64,
    allocated_cache_bytes: u64,
    bits_per_value_effective: f64,
    allocated_bytes_per_request: u64,
    fp16_baseline_bytes: u64,
    savings_vs_fp16_bytes: i64,
    savings_vs_fp16_fraction: f64,
}

fn validate_input(input: &Input) -> Result<(), Error> {
    let workload = &input.workload;
    if [
        workload.layers,
        workload.batch,
        workload.sequence,
        workload.kv_heads,
        workload.head_dim,
        workload.block_tokens,
        workload.quant_group_size,
        input.hardware.capacity_bytes,
    ]
    .contains(&0)
    {
        return Err(Error(
            "dimensions, block size, group size, and capacity must be positive".into(),
        ));
    }
    if input.hardware.reserved_bytes > input.hardware.capacity_bytes {
        return Err(Error(
            "reserved memory must not exceed hardware capacity".into(),
        ));
    }
    input.error_proxy.validate()
}

#[allow(clippy::cast_precision_loss)]
fn calculate_storage(input: &Input, allocated_tokens: u64) -> Result<StorageEstimate, Error> {
    let workload = &input.workload;
    let logical_vectors = mul(&[
        2,
        workload.layers,
        workload.batch,
        workload.sequence,
        workload.kv_heads,
    ])?;
    let logical_cache_bytes = bytes_for_vectors(
        logical_vectors,
        workload.head_dim,
        workload.precision.bits(),
    )?;
    let allocated_cache_bytes = allocation_for_tokens(workload, allocated_tokens)?;

    let allocated_vectors = mul(&[
        2,
        workload.layers,
        workload.batch,
        allocated_tokens,
        workload.kv_heads,
    ])?;
    let payload_values = mul(&[allocated_vectors, workload.head_dim])?;
    let tensor_bytes = bytes_for_vectors(
        allocated_vectors,
        workload.head_dim,
        workload.precision.bits(),
    )?;
    let block_waste_bytes = tensor_bytes
        .checked_sub(logical_cache_bytes)
        .ok_or_else(|| Error("internal allocation accounting error".into()))?;
    let metadata_bytes = allocated_cache_bytes
        .checked_sub(tensor_bytes)
        .ok_or_else(|| Error("internal metadata accounting error".into()))?;
    let fp16_baseline_bytes = bytes_for_vectors(allocated_vectors, workload.head_dim, 16)?;
    let savings = i128::from(fp16_baseline_bytes) - i128::from(allocated_cache_bytes);
    let savings_vs_fp16_bytes = i64::try_from(savings)
        .map_err(|_| Error("savings difference exceeds report range".into()))?;

    Ok(StorageEstimate {
        logical_cache_bytes,
        tensor_bytes,
        metadata_bytes,
        block_waste_bytes,
        allocated_cache_bytes,
        bits_per_value_effective: allocated_cache_bytes as f64 * 8.0 / payload_values as f64,
        allocated_bytes_per_request: allocated_cache_bytes / workload.batch,
        fp16_baseline_bytes,
        savings_vs_fp16_bytes,
        savings_vs_fp16_fraction: 1.0 - allocated_cache_bytes as f64 / fp16_baseline_bytes as f64,
    })
}

fn calculate_next_token_growth(workload: &Workload, allocated_tokens: u64) -> Result<u64, Error> {
    let next_token = workload
        .sequence
        .checked_add(1)
        .ok_or_else(|| Error("next-token sequence growth overflows".into()))?;
    let next_allocated_tokens = next_token
        .div_ceil(workload.block_tokens)
        .checked_mul(workload.block_tokens)
        .ok_or_else(|| Error("next-token allocation overflows".into()))?;
    if next_allocated_tokens == allocated_tokens {
        Ok(0)
    } else {
        allocation_for_tokens(workload, next_allocated_tokens - allocated_tokens)
    }
}

/// Estimate cache storage and format-level normalized error metrics.
///
/// # Errors
///
/// Returns an error for zero dimensions, invalid hardware or error-proxy input,
/// or arithmetic that cannot be represented in the report.
#[allow(clippy::cast_precision_loss)]
pub fn estimate(input: &Input) -> Result<Report, Error> {
    let workload = &input.workload;
    let hardware = &input.hardware;
    validate_input(input)?;
    let allocated_tokens = workload
        .sequence
        .div_ceil(workload.block_tokens)
        .checked_mul(workload.block_tokens)
        .ok_or_else(|| Error("byte calculation overflow".into()))?;
    let storage = calculate_storage(input, allocated_tokens)?;
    let available_bytes = hardware.capacity_bytes - hardware.reserved_bytes;
    let mse = input.error_proxy.normalized_mse(workload.precision);
    let next_token_growth_bytes = calculate_next_token_growth(workload, allocated_tokens)?;

    Ok(Report {
        report_version: 1,
        input: input.clone(),
        logical_cache_bytes: storage.logical_cache_bytes,
        tensor_bytes: storage.tensor_bytes,
        metadata_bytes: storage.metadata_bytes,
        block_waste_bytes: storage.block_waste_bytes,
        allocated_cache_bytes: storage.allocated_cache_bytes,
        bits_per_value_effective: storage.bits_per_value_effective,
        allocated_bytes_per_request: storage.allocated_bytes_per_request,
        next_token_growth_bytes,
        fp16_baseline_bytes: storage.fp16_baseline_bytes,
        savings_vs_fp16_bytes: storage.savings_vs_fp16_bytes,
        savings_vs_fp16_fraction: storage.savings_vs_fp16_fraction,
        normalized_mse_proxy: mse,
        normalized_rmse_proxy: mse.sqrt(),
        capacity_bytes: hardware.capacity_bytes,
        available_bytes,
        fits: storage.allocated_cache_bytes <= available_bytes,
        assumptions: vec![
            "Each decoder layer stores key and value vectors for every batch item, token, and KV head.",
            "Sequence allocation rounds each batch item's token count up to full blocks; block slots are included in payload and metadata.",
            "Quantization groups are independent within each key/value, layer, batch item, token, and KV-head vector, with a partial final head-dimension group when needed.",
            "INT8 and INT4 groups store an FP32 scale and an FP32 zero point, eight metadata bytes per group; each head vector is byte-aligned and allocator alignment is ignored.",
            "Normalized MSE values are configurable format-level proxies, not measured model or task error; calibration, outliers, and kernel behavior are not modeled.",
            "The FP16 baseline uses identical block rounding and has no quantization metadata.",
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(precision: Precision) -> Input {
        Input {
            workload: Workload {
                layers: 32,
                batch: 4,
                sequence: 1025,
                kv_heads: 8,
                head_dim: 128,
                precision,
                block_tokens: 16,
                quant_group_size: 64,
            },
            hardware: Hardware {
                capacity_bytes: 1 << 40,
                reserved_bytes: 0,
            },
            error_proxy: ErrorProxyConfig::default(),
        }
    }

    #[test]
    fn precision_tradeoff_and_rounding_are_consistent() {
        let int4 = estimate(&input(Precision::Int4)).unwrap();
        let int8 = estimate(&input(Precision::Int8)).unwrap();
        let fp16 = estimate(&input(Precision::Fp16)).unwrap();
        assert!(int4.allocated_cache_bytes < int8.allocated_cache_bytes);
        assert!(int8.allocated_cache_bytes < fp16.allocated_cache_bytes);
        assert_eq!(
            int4.block_waste_bytes,
            int4.tensor_bytes - int4.logical_cache_bytes
        );
        assert!(int4.normalized_mse_proxy > int8.normalized_mse_proxy);
        assert_eq!(int4.normalized_rmse_proxy, int4.normalized_mse_proxy.sqrt());
        assert_eq!(
            fp16.allocated_bytes_per_request,
            fp16.allocated_cache_bytes / 4
        );
    }

    #[test]
    fn metadata_groups_restart_for_each_head_vector() {
        let mut workload = input(Precision::Int4);
        workload.workload.layers = 1;
        workload.workload.batch = 1;
        workload.workload.sequence = 1;
        workload.workload.kv_heads = 1;
        workload.workload.head_dim = 65;
        workload.workload.block_tokens = 16;
        workload.workload.quant_group_size = 64;
        let two_groups = estimate(&workload).unwrap();
        assert_eq!(two_groups.metadata_bytes, 2 * 16 * 2 * 8);
        assert_eq!(two_groups.logical_cache_bytes, 2 * 33);
        assert_eq!(two_groups.tensor_bytes, 2 * 16 * 33);

        workload.workload.quant_group_size = 128;
        let one_group = estimate(&workload).unwrap();
        assert_eq!(one_group.metadata_bytes, 2 * 16 * 8);
        assert_eq!(two_groups.tensor_bytes, one_group.tensor_bytes);
    }

    #[test]
    fn reports_exact_block_and_batch_growth() {
        let mut at_boundary = input(Precision::Int8);
        at_boundary.workload.layers = 1;
        at_boundary.workload.batch = 2;
        at_boundary.workload.sequence = 16;
        at_boundary.workload.kv_heads = 1;
        at_boundary.workload.head_dim = 64;
        at_boundary.workload.block_tokens = 16;
        let report = estimate(&at_boundary).unwrap();
        assert!(report.next_token_growth_bytes > 0);
        assert_eq!(
            report.allocated_bytes_per_request * 2,
            report.allocated_cache_bytes
        );

        at_boundary.workload.sequence = 17;
        assert_eq!(estimate(&at_boundary).unwrap().next_token_growth_bytes, 0);
    }

    #[test]
    fn input_can_override_error_proxies_and_reject_invalid_values() {
        let mut configured = input(Precision::Int4);
        configured.error_proxy.int4_normalized_mse = 0.125;
        let report = estimate(&configured).unwrap();
        assert_eq!(report.normalized_mse_proxy, 0.125);
        assert_eq!(report.normalized_rmse_proxy, 0.125_f64.sqrt());

        configured.error_proxy.int4_normalized_mse = f64::NAN;
        assert!(estimate(&configured).is_err());
    }

    #[test]
    fn rejects_overflow_dimensions_and_invalid_hardware() {
        let mut overflow = input(Precision::Fp32);
        overflow.workload.layers = u64::MAX;
        assert!(estimate(&overflow).is_err());

        let mut invalid_hardware = input(Precision::Fp16);
        invalid_hardware.hardware.reserved_bytes = invalid_hardware.hardware.capacity_bytes + 1;
        assert!(estimate(&invalid_hardware).is_err());

        let mut zero_dimension = input(Precision::Fp16);
        zero_dimension.workload.kv_heads = 0;
        assert!(estimate(&zero_dimension).is_err());
    }
}
