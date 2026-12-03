use serde::{Deserialize, Serialize};
use std::fmt;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    F32,
    F16,
    Bf16,
    Int8,
    Int4,
}

impl DType {
    /// Number of bits stored for each element before packing.
    pub const fn bits_per_element(self) -> u8 {
        match self {
            Self::F32 => 32,
            Self::F16 | Self::Bf16 => 16,
            Self::Int8 => 8,
            Self::Int4 => 4,
        }
    }

    fn packed_bytes(self, elements: u128) -> Result<u128, AnalyzeError> {
        if self.bits_per_element() == 4 {
            Ok(elements.div_ceil(2))
        } else {
            elements
                .checked_mul(u128::from(self.bits_per_element() / 8))
                .ok_or_else(|| invalid("estimated byte count overflows"))
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u32,
    pub name: String,
    pub hardware: Hardware,
    pub layers: Vec<Layer>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hardware {
    pub name: String,
    pub peak_compute_flops_per_second: f64,
    pub memory_bandwidth_bytes_per_second: f64,
    pub memory_capacity_bytes: u128,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub name: String,
    #[serde(default)]
    pub attention: Option<Attention>,
    #[serde(default)]
    pub mlp: Option<Mlp>,
    #[serde(default)]
    pub normalization: Option<Normalization>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attention {
    pub batch_size: u64,
    pub query_tokens: u64,
    pub context_tokens: u64,
    pub hidden_size: u64,
    pub query_heads: u64,
    pub kv_heads: u64,
    pub head_dim: u64,
    pub dtype: DType,
    pub kv_dtype: DType,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mlp {
    pub batch_size: u64,
    pub tokens: u64,
    pub hidden_size: u64,
    pub intermediate_size: u64,
    pub dtype: DType,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Normalization {
    pub batch_size: u64,
    pub tokens: u64,
    pub hidden_size: u64,
    pub dtype: DType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Bottleneck {
    ComputeBound,
    BandwidthBound,
    Balanced,
    CapacityBound,
}

#[derive(Debug, Clone, Serialize)]
pub struct OperationReport {
    pub name: String,
    pub flops: u128,
    pub activation_bytes: u128,
    pub weight_bytes: u128,
    pub kv_cache_read_bytes: u128,
    pub kv_cache_write_bytes: u128,
    pub total_bytes: u128,
    pub arithmetic_intensity_flops_per_byte: f64,
    pub compute_time_seconds: f64,
    pub memory_time_seconds: f64,
    pub estimated_time_seconds: f64,
    pub bottleneck: Bottleneck,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayerReport {
    pub name: String,
    pub operations: Vec<OperationReport>,
    pub flops: u128,
    pub total_bytes: u128,
    pub estimated_time_seconds: f64,
    pub bottleneck: Bottleneck,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub workload: String,
    pub hardware: String,
    pub model_weight_bytes: u128,
    pub kv_cache_capacity_bytes: u128,
    pub resident_bytes: u128,
    pub memory_capacity_bytes: u128,
    pub capacity_utilization: f64,
    pub capacity_bound: bool,
    pub bottleneck: Bottleneck,
    pub layers: Vec<LayerReport>,
    pub total_flops: u128,
    pub total_bytes: u128,
    pub estimated_time_seconds: f64,
}

#[derive(Debug)]
pub struct AnalyzeError(String);

impl fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AnalyzeError {}

fn invalid(message: impl Into<String>) -> AnalyzeError {
    AnalyzeError(message.into())
}

fn positive(value: u64, field: &str) -> Result<(), AnalyzeError> {
    if value == 0 {
        Err(invalid(format!("{field} must be greater than zero")))
    } else {
        Ok(())
    }
}

fn product(values: &[u64]) -> Result<u128, AnalyzeError> {
    values.iter().try_fold(1_u128, |acc, value| {
        acc.checked_mul(u128::from(*value))
            .ok_or_else(|| invalid("workload dimensions overflow estimator"))
    })
}

fn add(left: u128, right: u128) -> Result<u128, AnalyzeError> {
    left.checked_add(right)
        .ok_or_else(|| invalid("estimated totals overflow"))
}

fn mul(value: u128, factor: u128) -> Result<u128, AnalyzeError> {
    value
        .checked_mul(factor)
        .ok_or_else(|| invalid("estimated traffic or FLOPs overflow"))
}

fn classify(compute: f64, memory: f64) -> Bottleneck {
    let ratio = compute / memory;
    if (ratio - 1.0).abs() <= 0.05 {
        Bottleneck::Balanced
    } else if ratio > 1.0 {
        Bottleneck::ComputeBound
    } else {
        Bottleneck::BandwidthBound
    }
}

fn operation(
    name: &str,
    flops: u128,
    activation_bytes: u128,
    weight_bytes: u128,
    kv_read: u128,
    kv_write: u128,
    hardware: &Hardware,
) -> Result<OperationReport, AnalyzeError> {
    let total_bytes = [activation_bytes, weight_bytes, kv_read, kv_write]
        .into_iter()
        .try_fold(0_u128, add)?;
    let compute_time = flops as f64 / hardware.peak_compute_flops_per_second;
    let memory_time = total_bytes as f64 / hardware.memory_bandwidth_bytes_per_second;
    if !compute_time.is_finite() || !memory_time.is_finite() {
        return Err(invalid("estimated operation time exceeds numeric range"));
    }
    Ok(OperationReport {
        name: name.to_owned(),
        flops,
        activation_bytes,
        weight_bytes,
        kv_cache_read_bytes: kv_read,
        kv_cache_write_bytes: kv_write,
        total_bytes,
        arithmetic_intensity_flops_per_byte: if total_bytes == 0 {
            0.0
        } else {
            flops as f64 / total_bytes as f64
        },
        compute_time_seconds: compute_time,
        memory_time_seconds: memory_time,
        estimated_time_seconds: compute_time.max(memory_time),
        bottleneck: classify(compute_time, memory_time),
    })
}

fn check_attention(a: &Attention) -> Result<(), AnalyzeError> {
    for (value, field) in [
        (a.batch_size, "attention.batch_size"),
        (a.query_tokens, "attention.query_tokens"),
        (a.hidden_size, "attention.hidden_size"),
        (a.query_heads, "attention.query_heads"),
        (a.kv_heads, "attention.kv_heads"),
        (a.head_dim, "attention.head_dim"),
    ] {
        positive(value, field)?;
    }
    if !a.query_heads.is_multiple_of(a.kv_heads) {
        return Err(invalid(
            "attention.query_heads must be divisible by attention.kv_heads",
        ));
    }
    if product(&[a.query_heads, a.head_dim])? != u128::from(a.hidden_size) {
        return Err(invalid(
            "attention.hidden_size must equal query_heads * head_dim",
        ));
    }
    Ok(())
}

fn estimate_attention(
    a: &Attention,
    hardware: &Hardware,
) -> Result<(OperationReport, u128, u128), AnalyzeError> {
    check_attention(a)?;
    let batch_tokens = product(&[a.batch_size, a.query_tokens])?;
    let hidden = u128::from(a.hidden_size);
    let kv_width = product(&[a.kv_heads, a.head_dim])?;
    let projections = mul(mul(batch_tokens, hidden)?, 2)?
        .checked_mul(
            hidden
                .checked_add(mul(kv_width, 2)?)
                .ok_or_else(|| invalid("attention dimensions overflow"))?,
        )
        .ok_or_else(|| invalid("attention FLOPs overflow"))?;
    let output_projection = mul(mul(batch_tokens, hidden)?, mul(hidden, 2)?)?;
    let score_and_value = mul(
        mul(
            product(&[a.batch_size, a.query_heads, a.head_dim])?,
            causal_attention_positions(a)?,
        )?,
        4,
    )?;
    let flops = add(add(projections, output_projection)?, score_and_value)?;

    let activation_elements = mul(batch_tokens, hidden)?;
    let activation_bytes = mul(a.dtype.packed_bytes(activation_elements)?, 4)?;
    let q_weights = mul(hidden, hidden)?;
    let kv_weights = mul(hidden, kv_width)?;
    let weight_bytes = [q_weights, kv_weights, kv_weights, q_weights]
        .into_iter()
        .try_fold(0_u128, |sum, elements| {
            add(sum, a.dtype.packed_bytes(elements)?)
        })?;
    let kv_elements = product(&[a.batch_size, a.query_tokens, a.kv_heads, a.head_dim])?;
    let kv_write = mul(a.kv_dtype.packed_bytes(kv_elements)?, 2)?;
    let kv_read_elements = mul(
        product(&[a.batch_size, a.kv_heads, a.head_dim])?,
        causal_attention_positions(a)?,
    )?;
    let kv_read = mul(a.kv_dtype.packed_bytes(kv_read_elements)?, 2)?;
    let operation = operation(
        "attention",
        flops,
        activation_bytes,
        weight_bytes,
        kv_read,
        kv_write,
        hardware,
    )?;
    let capacity_tokens = add(u128::from(a.context_tokens), u128::from(a.query_tokens))?;
    let capacity_elements = mul(
        product(&[a.batch_size, a.kv_heads, a.head_dim])?,
        capacity_tokens,
    )?;
    let capacity = mul(a.kv_dtype.packed_bytes(capacity_elements)?, 2)?;
    Ok((operation, weight_bytes, capacity))
}

/// Sum of attended key positions for a causal query chunk over a cached prefix.
fn causal_attention_positions(a: &Attention) -> Result<u128, AnalyzeError> {
    let queries = u128::from(a.query_tokens);
    let prefix_positions = mul(queries, u128::from(a.context_tokens))?;
    let triangular_positions = mul(queries, queries + 1)? / 2;
    add(prefix_positions, triangular_positions)
}

fn estimate_mlp(m: &Mlp, hardware: &Hardware) -> Result<(OperationReport, u128), AnalyzeError> {
    for (value, field) in [
        (m.batch_size, "mlp.batch_size"),
        (m.tokens, "mlp.tokens"),
        (m.hidden_size, "mlp.hidden_size"),
        (m.intermediate_size, "mlp.intermediate_size"),
    ] {
        positive(value, field)?;
    }
    let rows = product(&[m.batch_size, m.tokens])?;
    let matrix_elements = mul(m.hidden_size.into(), m.intermediate_size.into())?;
    let parameters = mul(matrix_elements, 2)?;
    let flops = mul(mul(rows, parameters)?, 2)?;
    let hidden_activations = mul(rows, m.hidden_size.into())?;
    let intermediate_activations = mul(rows, m.intermediate_size.into())?;
    let activation_traffic = add(
        m.dtype.packed_bytes(hidden_activations)?,
        m.dtype.packed_bytes(intermediate_activations)?,
    )?;
    let activation_bytes = mul(activation_traffic, 2)?;
    let weight_bytes = mul(m.dtype.packed_bytes(matrix_elements)?, 2)?;
    Ok((
        operation("mlp", flops, activation_bytes, weight_bytes, 0, 0, hardware)?,
        weight_bytes,
    ))
}

fn estimate_norm(n: &Normalization, hardware: &Hardware) -> Result<OperationReport, AnalyzeError> {
    for (value, field) in [
        (n.batch_size, "normalization.batch_size"),
        (n.tokens, "normalization.tokens"),
        (n.hidden_size, "normalization.hidden_size"),
    ] {
        positive(value, field)?;
    }
    let elements = product(&[n.batch_size, n.tokens, n.hidden_size])?;
    let flops = mul(elements, 5)?;
    let traffic = mul(n.dtype.packed_bytes(elements)?, 2)?;
    operation("normalization", flops, traffic, 0, 0, 0, hardware)
}

pub fn analyze(workload: &Workload) -> Result<Report, AnalyzeError> {
    if workload.schema_version != SCHEMA_VERSION {
        return Err(invalid(format!(
            "unsupported schema_version {}, expected {SCHEMA_VERSION}",
            workload.schema_version
        )));
    }
    if workload.name.is_empty() {
        return Err(invalid("workload.name must not be empty"));
    }
    let hardware = &workload.hardware;
    if hardware.name.is_empty() {
        return Err(invalid("hardware.name must not be empty"));
    }
    if !hardware.peak_compute_flops_per_second.is_finite()
        || hardware.peak_compute_flops_per_second <= 0.0
    {
        return Err(invalid(
            "hardware.peak_compute_flops_per_second must be finite and positive",
        ));
    }
    if !hardware.memory_bandwidth_bytes_per_second.is_finite()
        || hardware.memory_bandwidth_bytes_per_second <= 0.0
    {
        return Err(invalid(
            "hardware.memory_bandwidth_bytes_per_second must be finite and positive",
        ));
    }
    if hardware.memory_capacity_bytes == 0 {
        return Err(invalid(
            "hardware.memory_capacity_bytes must be greater than zero",
        ));
    }
    if workload.layers.is_empty() {
        return Err(invalid("workload.layers must contain at least one layer"));
    }

    let mut layer_reports = Vec::with_capacity(workload.layers.len());
    let mut model_weight_bytes = 0_u128;
    let mut kv_cache_capacity_bytes = 0_u128;
    let mut total_flops = 0_u128;
    let mut total_bytes = 0_u128;
    let mut estimated_time_seconds = 0.0_f64;
    for layer in &workload.layers {
        if layer.name.is_empty() {
            return Err(invalid("layer.name must not be empty"));
        }
        let mut operations = Vec::new();
        if let Some(attention) = &layer.attention {
            let (report, weights, capacity) = estimate_attention(attention, hardware)?;
            model_weight_bytes = add(model_weight_bytes, weights)?;
            kv_cache_capacity_bytes = add(kv_cache_capacity_bytes, capacity)?;
            operations.push(report);
        }
        if let Some(mlp) = &layer.mlp {
            let (report, weights) = estimate_mlp(mlp, hardware)?;
            model_weight_bytes = add(model_weight_bytes, weights)?;
            operations.push(report);
        }
        if let Some(norm) = &layer.normalization {
            operations.push(estimate_norm(norm, hardware)?);
        }
        if operations.is_empty() {
            return Err(invalid(format!("layer '{}' has no operations", layer.name)));
        }
        let flops = operations
            .iter()
            .try_fold(0_u128, |sum, op| add(sum, op.flops))?;
        let bytes = operations
            .iter()
            .try_fold(0_u128, |sum, op| add(sum, op.total_bytes))?;
        let time: f64 = operations.iter().map(|op| op.estimated_time_seconds).sum();
        let compute: f64 = operations.iter().map(|op| op.compute_time_seconds).sum();
        let memory: f64 = operations.iter().map(|op| op.memory_time_seconds).sum();
        if !time.is_finite() || !compute.is_finite() || !memory.is_finite() {
            return Err(invalid("estimated layer time exceeds numeric range"));
        }
        total_flops = add(total_flops, flops)?;
        total_bytes = add(total_bytes, bytes)?;
        estimated_time_seconds += time;
        layer_reports.push(LayerReport {
            name: layer.name.clone(),
            operations,
            flops,
            total_bytes: bytes,
            estimated_time_seconds: time,
            bottleneck: classify(compute, memory),
        });
    }
    let resident_bytes = add(model_weight_bytes, kv_cache_capacity_bytes)?;
    let capacity_bound = resident_bytes > hardware.memory_capacity_bytes;
    let capacity_utilization = resident_bytes as f64 / hardware.memory_capacity_bytes as f64;
    let compute_time = total_flops as f64 / hardware.peak_compute_flops_per_second;
    let memory_time = total_bytes as f64 / hardware.memory_bandwidth_bytes_per_second;
    if !capacity_utilization.is_finite()
        || !compute_time.is_finite()
        || !memory_time.is_finite()
        || !estimated_time_seconds.is_finite()
    {
        return Err(invalid("estimated totals exceed numeric range"));
    }
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        workload: workload.name.clone(),
        hardware: hardware.name.clone(),
        model_weight_bytes,
        kv_cache_capacity_bytes,
        resident_bytes,
        memory_capacity_bytes: hardware.memory_capacity_bytes,
        capacity_utilization,
        capacity_bound,
        bottleneck: if capacity_bound {
            Bottleneck::CapacityBound
        } else {
            classify(compute_time, memory_time)
        },
        layers: layer_reports,
        total_flops,
        total_bytes,
        estimated_time_seconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hardware() -> Hardware {
        Hardware {
            name: "test".into(),
            peak_compute_flops_per_second: 1_000.0,
            memory_bandwidth_bytes_per_second: 100.0,
            memory_capacity_bytes: 1_000_000,
        }
    }

    #[test]
    fn hand_calculated_mlp_reports_work_traffic_and_roofline() {
        let workload = Workload {
            schema_version: 1,
            name: "fixture".into(),
            hardware: hardware(),
            layers: vec![Layer {
                name: "layer0".into(),
                attention: None,
                mlp: Some(Mlp {
                    batch_size: 1,
                    tokens: 1,
                    hidden_size: 2,
                    intermediate_size: 4,
                    dtype: DType::F32,
                }),
                normalization: None,
            }],
        };
        let report = analyze(&workload).unwrap();
        let op = &report.layers[0].operations[0];
        assert_eq!(op.flops, 32);
        assert_eq!(op.weight_bytes, 64);
        assert_eq!(op.activation_bytes, 48);
        assert_eq!(op.total_bytes, 112);
        assert!((op.arithmetic_intensity_flops_per_byte - (32.0 / 112.0)).abs() < 1e-12);
        assert_eq!(op.bottleneck, Bottleneck::BandwidthBound);
    }

    #[test]
    fn hand_calculated_gqa_attention_includes_kv_reads_and_capacity() {
        let workload = Workload {
            schema_version: 1,
            name: "attention".into(),
            hardware: hardware(),
            layers: vec![Layer {
                name: "layer0".into(),
                attention: Some(Attention {
                    batch_size: 1,
                    query_tokens: 1,
                    context_tokens: 2,
                    hidden_size: 4,
                    query_heads: 2,
                    kv_heads: 1,
                    head_dim: 2,
                    dtype: DType::F16,
                    kv_dtype: DType::F16,
                }),
                mlp: None,
                normalization: None,
            }],
        };
        let report = analyze(&workload).unwrap();
        let op = &report.layers[0].operations[0];
        assert_eq!(op.flops, 144);
        assert_eq!(op.kv_cache_read_bytes, 24);
        assert_eq!(op.kv_cache_write_bytes, 8);
        assert_eq!(report.kv_cache_capacity_bytes, 24);
        assert_eq!(report.model_weight_bytes, 96);
    }

    #[test]
    fn causal_prefill_allows_an_empty_cached_prefix() {
        let workload = Workload {
            schema_version: 1,
            name: "prefill".into(),
            hardware: hardware(),
            layers: vec![Layer {
                name: "layer0".into(),
                attention: Some(Attention {
                    batch_size: 1,
                    query_tokens: 2,
                    context_tokens: 0,
                    hidden_size: 1,
                    query_heads: 1,
                    kv_heads: 1,
                    head_dim: 1,
                    dtype: DType::F16,
                    kv_dtype: DType::F16,
                }),
                mlp: None,
                normalization: None,
            }],
        };

        let report = analyze(&workload).unwrap();
        let attention = &report.layers[0].operations[0];
        assert_eq!(attention.flops, 28);
        assert_eq!(attention.kv_cache_read_bytes, 12);
        assert_eq!(attention.kv_cache_write_bytes, 8);
        assert_eq!(report.kv_cache_capacity_bytes, 8);
    }

    #[test]
    fn int4_rounds_each_tensor_to_whole_bytes() {
        let workload = Workload {
            schema_version: 1,
            name: "packed".into(),
            hardware: hardware(),
            layers: vec![Layer {
                name: "layer0".into(),
                attention: None,
                mlp: Some(Mlp {
                    batch_size: 1,
                    tokens: 1,
                    hidden_size: 1,
                    intermediate_size: 1,
                    dtype: DType::Int4,
                }),
                normalization: None,
            }],
        };
        let report = analyze(&workload).unwrap();
        let op = &report.layers[0].operations[0];
        assert_eq!(op.weight_bytes, 2);
        assert_eq!(op.activation_bytes, 4);
    }

    #[test]
    fn rejects_invalid_head_layout_and_capacity_overflow() {
        let mut workload: Workload = serde_json::from_str(r#"{"schema_version":1,"name":"x","hardware":{"name":"h","peak_compute_flops_per_second":1,"memory_bandwidth_bytes_per_second":1,"memory_capacity_bytes":1},"layers":[{"name":"a","attention":{"batch_size":1,"query_tokens":1,"context_tokens":2,"hidden_size":4,"query_heads":2,"kv_heads":3,"head_dim":2,"dtype":"f16","kv_dtype":"f16"}}]}"#).unwrap();
        assert!(analyze(&workload).is_err());
        workload.layers[0].attention.as_mut().unwrap().kv_heads = 1;
        let report = analyze(&workload).unwrap();
        assert!(report.capacity_bound);
        assert_eq!(report.bottleneck, Bottleneck::CapacityBound);
    }
}
