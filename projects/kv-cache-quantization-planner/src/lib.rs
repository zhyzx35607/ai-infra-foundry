use serde::{Deserialize, Serialize};
use std::fmt;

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
    const fn proxy_mse(self) -> f64 {
        match self {
            Self::Fp32 => 0.0,
            Self::Fp16 => 0.000_000_03,
            Self::Bf16 => 0.000_000_3,
            Self::Int8 => 0.0013,
            Self::Int4 => 0.021,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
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
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Hardware {
    pub capacity_bytes: u64,
    #[serde(default)]
    pub reserved_bytes: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Input {
    pub workload: Workload,
    pub hardware: Hardware,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub report_version: u32,
    pub input: Input,
    pub logical_cache_bytes: u64,
    pub allocated_cache_bytes: u64,
    pub tensor_bytes: u64,
    pub metadata_bytes: u64,
    pub block_waste_bytes: u64,
    pub bits_per_value_effective: f64,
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
    values.iter().try_fold(1_u64, |v, n| {
        v.checked_mul(*n)
            .ok_or_else(|| Error("byte calculation overflow".into()))
    })
}
fn add(a: u64, b: u64) -> Result<u64, Error> {
    a.checked_add(b)
        .ok_or_else(|| Error("byte calculation overflow".into()))
}
/// Estimate allocated cache bytes and format-level error metrics.
///
/// # Errors
///
/// Returns an error for invalid dimensions, unsupported bounds, or any arithmetic overflow.
#[allow(clippy::cast_precision_loss)]
pub fn estimate(input: &Input) -> Result<Report, Error> {
    let w = &input.workload;
    let h = &input.hardware;
    if [
        w.layers,
        w.batch,
        w.sequence,
        w.kv_heads,
        w.head_dim,
        w.block_tokens,
        w.quant_group_size,
        h.capacity_bytes,
    ]
    .contains(&0)
    {
        return Err(Error(
            "dimensions, block size, group size, and capacity must be positive".into(),
        ));
    }
    if w.layers > 4096
        || w.batch > 65536
        || w.sequence > 10_000_000
        || w.kv_heads > 65536
        || w.head_dim > 65536
        || w.block_tokens > 1_000_000
        || w.quant_group_size > 1_000_000
        || h.reserved_bytes > h.capacity_bytes
    {
        return Err(Error(
            "input exceeds supported bounds or reserved memory exceeds capacity".into(),
        ));
    }
    let values = mul(&[2, w.layers, w.batch, w.sequence, w.kv_heads, w.head_dim])?;
    let logical_bits = mul(&[values, w.precision.bits()])?;
    let logical = (logical_bits
        .checked_add(7)
        .ok_or_else(|| Error("byte calculation overflow".into()))?)
        / 8;
    let blocks = w.sequence.div_ceil(w.block_tokens);
    let allocated_values = mul(&[
        2,
        w.layers,
        w.batch,
        blocks,
        w.block_tokens,
        w.kv_heads,
        w.head_dim,
    ])?;
    let tensor = mul(&[allocated_values, w.precision.bits()])?
        .checked_add(7)
        .ok_or_else(|| Error("byte calculation overflow".into()))?
        / 8;
    let block_waste = tensor
        .checked_sub(logical)
        .ok_or_else(|| Error("internal allocation accounting error".into()))?;
    let metadata_per_group = if w.precision.bits() < 16 { 4 } else { 0 };
    let groups = allocated_values.div_ceil(w.quant_group_size);
    let metadata = mul(&[groups, metadata_per_group])?;
    let allocated = add(tensor, metadata)?;
    let baseline = mul(&[allocated_values, 2])?
        .checked_add(7)
        .ok_or_else(|| Error("byte calculation overflow".into()))?
        / 8;
    let delta = i128::from(baseline) - i128::from(allocated);
    let available = h.capacity_bytes - h.reserved_bytes;
    let mse = w.precision.proxy_mse();
    Ok(Report { report_version:1,input:input.clone(),logical_cache_bytes:logical,allocated_cache_bytes:allocated,tensor_bytes:tensor,metadata_bytes:metadata,block_waste_bytes:block_waste,bits_per_value_effective:allocated as f64/allocated_values as f64*8.0,fp16_baseline_bytes:baseline,savings_vs_fp16_bytes:i64::try_from(delta).map_err(|_|Error("savings difference exceeds report range".into()))?,savings_vs_fp16_fraction:1.0-allocated as f64/baseline as f64,normalized_mse_proxy:mse,normalized_rmse_proxy:mse.sqrt(),capacity_bytes:h.capacity_bytes,available_bytes:available,fits:allocated<=available,assumptions:vec!["Cache contains K and V for every layer, batch item, sequence token, KV head, and head dimension.","Paged allocation rounds sequence tokens up to whole blocks; no cross-request block sharing is modeled.","Sub-16-bit formats store one FP32 scale and one FP32 zero-point per quantization group; group packing/alignment is ignored.","Error values are format-level normalized MSE proxies, not measured model or task error; calibration, outliers, and kernels are not modeled.","FP16 baseline includes identical block rounding and no quantization metadata."] })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn input(p: Precision) -> Input {
        Input {
            workload: Workload {
                layers: 32,
                batch: 4,
                sequence: 1025,
                kv_heads: 8,
                head_dim: 128,
                precision: p,
                block_tokens: 16,
                quant_group_size: 64,
            },
            hardware: Hardware {
                capacity_bytes: 1 << 40,
                reserved_bytes: 0,
            },
        }
    }
    #[test]
    fn precision_tradeoff_and_rounding_are_consistent() {
        let a = estimate(&input(Precision::Int4)).unwrap();
        let b = estimate(&input(Precision::Int8)).unwrap();
        let c = estimate(&input(Precision::Fp16)).unwrap();
        assert!(
            a.allocated_cache_bytes < b.allocated_cache_bytes
                && b.allocated_cache_bytes < c.allocated_cache_bytes
        );
        assert_eq!(a.block_waste_bytes, a.tensor_bytes - a.logical_cache_bytes);
        assert!(a.normalized_mse_proxy > b.normalized_mse_proxy);
    }
    #[test]
    fn rejects_overflow_and_invalid_hardware() {
        let mut i = input(Precision::Fp32);
        i.workload.layers = u64::MAX;
        assert!(estimate(&i).is_err());
        let mut j = input(Precision::Fp16);
        j.hardware.reserved_bytes = j.hardware.capacity_bytes + 1;
        assert!(estimate(&j).is_err());
    }
}
