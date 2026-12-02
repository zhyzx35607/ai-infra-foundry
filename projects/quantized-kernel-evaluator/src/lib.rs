use serde::{Deserialize, Serialize};

pub const MAX_FIXTURE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ELEMENTS: usize = 1_000_000;
pub const MAX_CANDIDATES: usize = 64;
pub const MAX_MAC_OPERATIONS: u64 = 100_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Matrix {
    pub rows: usize,
    pub cols: usize,
    pub values: Vec<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Granularity {
    PerTensor,
    PerChannel,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    Symmetric,
    Asymmetric,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Quantization {
    pub bit_widths: Vec<u8>,
    pub schemes: Vec<Scheme>,
    pub granularities: Vec<Granularity>,
    #[serde(default)]
    pub calibration_range: Option<[f64; 2]>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Fixture {
    pub schema_version: u32,
    pub name: String,
    pub lhs: Matrix,
    pub rhs: Matrix,
    pub quantization: Quantization,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ErrorMetrics {
    pub max_absolute_error: f64,
    pub rmse: f64,
    pub relative_error: f64,
    pub cosine_similarity: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct QuantParams {
    pub channel: Option<usize>,
    pub min: f64,
    pub max: f64,
    pub scale: f64,
    pub zero_point: i64,
    pub qmin: i64,
    pub qmax: i64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Candidate {
    pub bit_width: u8,
    pub scheme: Scheme,
    pub granularity: Granularity,
    pub storage_bytes: u64,
    pub parameter_storage_bytes: u64,
    pub mac_operations: u64,
    pub estimated_bit_operations: u64,
    pub weight_error: ErrorMetrics,
    pub output_error: ErrorMetrics,
    pub parameters: Vec<QuantParams>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub schema_version: u32,
    pub fixture: String,
    pub output_shape: [usize; 2],
    pub candidates: Vec<Candidate>,
}

fn matrix_len(matrix: &Matrix, label: &str) -> Result<usize, String> {
    if matrix.rows == 0 || matrix.cols == 0 {
        return Err(format!("{label} dimensions must be positive"));
    }
    let count = matrix
        .rows
        .checked_mul(matrix.cols)
        .ok_or_else(|| format!("{label} shape overflows"))?;
    if count > MAX_ELEMENTS {
        return Err(format!("{label} exceeds {MAX_ELEMENTS} element limit"));
    }
    if matrix.values.len() != count {
        return Err(format!(
            "{label} shape requires {count} values, got {}",
            matrix.values.len()
        ));
    }
    if matrix.values.iter().any(|value| !value.is_finite()) {
        return Err(format!("{label} values must be finite"));
    }
    Ok(count)
}

fn metrics(reference: &[f64], actual: &[f64]) -> ErrorMetrics {
    let mut max_absolute_error: f64 = 0.0;
    let mut squared_error = 0.0;
    let mut reference_norm = 0.0;
    let mut actual_norm = 0.0;
    let mut dot = 0.0;
    for (&expected, &observed) in reference.iter().zip(actual) {
        let delta = observed - expected;
        max_absolute_error = max_absolute_error.max(delta.abs());
        squared_error += delta * delta;
        reference_norm += expected * expected;
        actual_norm += observed * observed;
        dot += expected * observed;
    }
    let rmse = (squared_error / reference.len() as f64).sqrt();
    let relative_error = if reference_norm == 0.0 {
        if squared_error == 0.0 {
            0.0
        } else {
            f64::INFINITY
        }
    } else {
        squared_error.sqrt() / reference_norm.sqrt()
    };
    let cosine_similarity = if reference_norm == 0.0 || actual_norm == 0.0 {
        if reference_norm == actual_norm {
            1.0
        } else {
            0.0
        }
    } else {
        dot / (reference_norm.sqrt() * actual_norm.sqrt())
    };
    ErrorMetrics {
        max_absolute_error,
        rmse,
        relative_error,
        cosine_similarity,
    }
}

fn reference_matmul(lhs: &Matrix, rhs: &Matrix) -> Vec<f64> {
    let mut output = vec![0.0; lhs.rows * rhs.cols];
    for row in 0..lhs.rows {
        for col in 0..rhs.cols {
            let mut sum = 0.0;
            for inner in 0..lhs.cols {
                sum += lhs.values[row * lhs.cols + inner] * rhs.values[inner * rhs.cols + col];
            }
            output[row * rhs.cols + col] = sum;
        }
    }
    output
}

fn quant_params(bits: u8, scheme: Scheme, channel: Option<usize>, range: [f64; 2]) -> QuantParams {
    let (qmin, qmax, scale, zero_point) = match scheme {
        Scheme::Symmetric => {
            let qmax = (1_i64 << (bits - 1)) - 1;
            let magnitude = range[0].abs().max(range[1].abs());
            let scale = if magnitude == 0.0 {
                1.0
            } else {
                magnitude / qmax as f64
            };
            (-qmax, qmax, scale, 0)
        }
        Scheme::Asymmetric => {
            let qmax = (1_i64 << bits) - 1;
            let width = range[1] - range[0];
            let scale = if width == 0.0 {
                1.0
            } else {
                width / qmax as f64
            };
            let zero = if width == 0.0 {
                0
            } else {
                (-(range[0] / scale)).round().clamp(0.0, qmax as f64) as i64
            };
            (0, qmax, scale, zero)
        }
    };
    QuantParams {
        channel,
        min: range[0],
        max: range[1],
        scale,
        zero_point,
        qmin,
        qmax,
    }
}

fn dequantize(value: f64, params: &QuantParams) -> f64 {
    let quantized = (value / params.scale).round() as i64 + params.zero_point;
    (quantized.clamp(params.qmin, params.qmax) - params.zero_point) as f64 * params.scale
}

pub fn evaluate(fixture: &Fixture) -> Result<Report, String> {
    if fixture.schema_version != 1 {
        return Err(format!(
            "unsupported schema_version {}",
            fixture.schema_version
        ));
    }
    matrix_len(&fixture.lhs, "lhs")?;
    let rhs_count = matrix_len(&fixture.rhs, "rhs")?;
    if fixture.lhs.cols != fixture.rhs.rows {
        return Err("lhs columns must equal rhs rows".into());
    }
    let output_count = fixture
        .lhs
        .rows
        .checked_mul(fixture.rhs.cols)
        .ok_or("output shape overflows")?;
    if output_count > MAX_ELEMENTS {
        return Err(format!("output exceeds {MAX_ELEMENTS} element limit"));
    }
    let mac_operations = (fixture.lhs.rows as u64)
        .checked_mul(fixture.lhs.cols as u64)
        .and_then(|count| count.checked_mul(fixture.rhs.cols as u64))
        .ok_or("MAC operation count overflows")?;
    if mac_operations > MAX_MAC_OPERATIONS {
        return Err(format!(
            "matrix multiply exceeds {MAX_MAC_OPERATIONS} MAC limit"
        ));
    }
    let quant = &fixture.quantization;
    if quant.bit_widths.is_empty() || quant.schemes.is_empty() || quant.granularities.is_empty() {
        return Err("bit_widths, schemes, and granularities must be non-empty".into());
    }
    if quant.bit_widths.iter().any(|bits| !(2..=16).contains(bits)) {
        return Err("bit widths must be in 2..=16".into());
    }
    let candidates_len = quant
        .bit_widths
        .len()
        .checked_mul(quant.schemes.len())
        .and_then(|count| count.checked_mul(quant.granularities.len()))
        .ok_or("candidate count overflows")?;
    if candidates_len > MAX_CANDIDATES {
        return Err(format!("candidate count exceeds {MAX_CANDIDATES}"));
    }
    if quant
        .calibration_range
        .is_some_and(|range| !range[0].is_finite() || !range[1].is_finite() || range[0] > range[1])
    {
        return Err("calibration_range must be finite and ordered".into());
    }
    let reference = reference_matmul(&fixture.lhs, &fixture.rhs);
    let mut candidates = Vec::with_capacity(candidates_len);
    for &bits in &quant.bit_widths {
        for &scheme in &quant.schemes {
            for &granularity in &quant.granularities {
                let channel_count = if granularity == Granularity::PerChannel {
                    fixture.rhs.cols
                } else {
                    1
                };
                let mut parameters = Vec::with_capacity(channel_count);
                for channel in 0..channel_count {
                    let values: Vec<f64> = if granularity == Granularity::PerChannel {
                        (0..fixture.rhs.rows)
                            .map(|row| fixture.rhs.values[row * fixture.rhs.cols + channel])
                            .collect()
                    } else {
                        fixture.rhs.values.clone()
                    };
                    let data_min = values.iter().copied().fold(f64::INFINITY, f64::min);
                    let data_max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    let range = quant.calibration_range.unwrap_or([data_min, data_max]);
                    parameters.push(quant_params(
                        bits,
                        scheme,
                        (granularity == Granularity::PerChannel).then_some(channel),
                        range,
                    ));
                }
                let mut reconstructed_weights = Vec::with_capacity(rhs_count);
                for row in 0..fixture.rhs.rows {
                    for col in 0..fixture.rhs.cols {
                        let channel = if granularity == Granularity::PerChannel {
                            col
                        } else {
                            0
                        };
                        reconstructed_weights.push(dequantize(
                            fixture.rhs.values[row * fixture.rhs.cols + col],
                            &parameters[channel],
                        ));
                    }
                }
                let quantized_rhs = Matrix {
                    rows: fixture.rhs.rows,
                    cols: fixture.rhs.cols,
                    values: reconstructed_weights.clone(),
                };
                let output = reference_matmul(&fixture.lhs, &quantized_rhs);
                let storage_bits = (rhs_count as u64)
                    .checked_mul(u64::from(bits))
                    .ok_or("storage size overflows")?;
                let storage_bytes = storage_bits
                    .checked_add(7)
                    .ok_or("storage size overflows")?
                    / 8;
                let parameter_storage_bytes = (channel_count as u64)
                    .checked_mul(8)
                    .ok_or("parameter storage size overflows")?;
                let estimated_bit_operations = mac_operations
                    .checked_mul(u64::from(bits))
                    .ok_or("bit operation count overflows")?;
                candidates.push(Candidate {
                    bit_width: bits,
                    scheme,
                    granularity,
                    storage_bytes,
                    parameter_storage_bytes,
                    mac_operations,
                    estimated_bit_operations,
                    weight_error: metrics(&fixture.rhs.values, &reconstructed_weights),
                    output_error: metrics(&reference, &output),
                    parameters,
                });
            }
        }
    }
    candidates.sort_by_key(|candidate| {
        (
            candidate.bit_width,
            candidate.scheme as u8,
            candidate.granularity as u8,
        )
    });
    Ok(Report {
        schema_version: 1,
        fixture: fixture.name.clone(),
        output_shape: [fixture.lhs.rows, fixture.rhs.cols],
        candidates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Fixture {
        Fixture {
            schema_version: 1,
            name: "known-values".into(),
            lhs: Matrix {
                rows: 1,
                cols: 2,
                values: vec![1.0, 1.0],
            },
            rhs: Matrix {
                rows: 2,
                cols: 2,
                values: vec![0.0, 1.0, 2.0, 3.0],
            },
            quantization: Quantization {
                bit_widths: vec![2],
                schemes: vec![Scheme::Asymmetric],
                granularities: vec![Granularity::PerTensor],
                calibration_range: Some([0.0, 3.0]),
            },
        }
    }

    #[test]
    fn reports_known_quantization_error_and_storage() {
        let report = evaluate(&fixture()).unwrap();
        let candidate = &report.candidates[0];
        assert_eq!(candidate.storage_bytes, 1);
        assert_eq!(candidate.mac_operations, 4);
        assert_eq!(candidate.weight_error.max_absolute_error, 0.0);
        assert_eq!(candidate.output_error.rmse, 0.0);
    }

    #[test]
    fn rejects_mismatched_shapes_and_bad_calibration_ranges() {
        let mut input = fixture();
        input.rhs.rows = 3;
        input.rhs.values.resize(6, 0.0);
        assert!(evaluate(&input).unwrap_err().contains("lhs columns"));
        let mut input = fixture();
        input.quantization.calibration_range = Some([2.0, 1.0]);
        assert!(evaluate(&input).unwrap_err().contains("calibration_range"));
    }
}
