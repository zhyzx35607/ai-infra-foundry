//! Symmetric int8 quantization and blocked integer matrix multiplication.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    InvalidScale,
    NonFiniteInput { index: usize },
    ShapeMismatch { expected: usize, actual: usize },
    DimensionMismatch { left_cols: usize, right_rows: usize },
    InvalidBlockSize,
    AccumulatorOverflow,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidScale => write!(f, "scale must be finite and positive"),
            Self::NonFiniteInput { index } => write!(f, "input at index {index} is not finite"),
            Self::ShapeMismatch { expected, actual } => {
                write!(f, "expected {expected} values, got {actual}")
            }
            Self::DimensionMismatch {
                left_cols,
                right_rows,
            } => write!(f, "inner dimensions differ: {left_cols} != {right_rows}"),
            Self::InvalidBlockSize => write!(f, "block size must be positive"),
            Self::AccumulatorOverflow => write!(f, "integer accumulator overflow"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, PartialEq)]
pub struct Quantized {
    pub values: Vec<i8>,
    /// One scale for per-tensor quantization, or one scale per row.
    pub scales: Vec<f32>,
    pub rows: usize,
    pub cols: usize,
}

fn quantize_with_scales(values: &[f32], scales: &[f32]) -> Result<Vec<i8>, Error> {
    let mut result = Vec::with_capacity(values.len());
    for (i, &value) in values.iter().enumerate() {
        if !value.is_finite() {
            return Err(Error::NonFiniteInput { index: i });
        }
        let scale = scales[if scales.len() == 1 {
            0
        } else {
            i / (values.len() / scales.len())
        }];
        let q = (value / scale).round().clamp(-127.0, 127.0);
        if !q.is_finite() {
            return Err(Error::NonFiniteInput { index: i });
        }
        result.push(q as i8);
    }
    Ok(result)
}

pub fn quantize_per_tensor(values: &[f32], rows: usize, cols: usize) -> Result<Quantized, Error> {
    if rows.checked_mul(cols) != Some(values.len()) {
        return Err(Error::ShapeMismatch {
            expected: rows.saturating_mul(cols),
            actual: values.len(),
        });
    }
    let mut max = 0.0_f32;
    for (i, &v) in values.iter().enumerate() {
        if !v.is_finite() {
            return Err(Error::NonFiniteInput { index: i });
        }
        max = max.max(v.abs());
    }
    let scale = if max == 0.0 { 1.0 } else { max / 127.0 };
    let q = quantize_with_scales(values, &[scale])?;
    Ok(Quantized {
        values: q,
        scales: vec![scale],
        rows,
        cols,
    })
}

pub fn quantize_per_row(values: &[f32], rows: usize, cols: usize) -> Result<Quantized, Error> {
    if rows.checked_mul(cols) != Some(values.len()) {
        return Err(Error::ShapeMismatch {
            expected: rows.saturating_mul(cols),
            actual: values.len(),
        });
    }
    let mut scales = Vec::with_capacity(rows);
    for row in 0..rows {
        let slice = &values[row * cols..(row + 1) * cols];
        let mut max = 0.0_f32;
        for (j, &v) in slice.iter().enumerate() {
            if !v.is_finite() {
                return Err(Error::NonFiniteInput {
                    index: row * cols + j,
                });
            }
            max = max.max(v.abs());
        }
        scales.push(if max == 0.0 { 1.0 } else { max / 127.0 });
    }
    let q = if values.is_empty() {
        Vec::new()
    } else {
        quantize_with_scales(values, &scales)?
    };
    Ok(Quantized {
        values: q,
        scales,
        rows,
        cols,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Matrix {
    pub rows: usize,
    pub cols: usize,
    pub values: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntMatrix {
    pub rows: usize,
    pub cols: usize,
    pub values: Vec<i8>,
}

impl IntMatrix {
    pub fn new(rows: usize, cols: usize, values: Vec<i8>) -> Result<Self, Error> {
        if rows.checked_mul(cols) != Some(values.len()) {
            return Err(Error::ShapeMismatch {
                expected: rows.saturating_mul(cols),
                actual: values.len(),
            });
        }
        Ok(Self { rows, cols, values })
    }
}

pub fn matmul_i8_reference(a: &IntMatrix, b: &IntMatrix) -> Result<Vec<i32>, Error> {
    matmul_i8_tiled(a, b, usize::MAX)
}

pub fn matmul_i8_tiled(a: &IntMatrix, b: &IntMatrix, tile: usize) -> Result<Vec<i32>, Error> {
    if tile == 0 {
        return Err(Error::InvalidBlockSize);
    }
    if a.cols != b.rows {
        return Err(Error::DimensionMismatch {
            left_cols: a.cols,
            right_rows: b.rows,
        });
    }
    let out_len = a
        .rows
        .checked_mul(b.cols)
        .ok_or(Error::AccumulatorOverflow)?;
    if a.rows.checked_mul(a.cols) != Some(a.values.len()) {
        return Err(Error::ShapeMismatch {
            expected: a.rows.saturating_mul(a.cols),
            actual: a.values.len(),
        });
    }
    if b.rows.checked_mul(b.cols) != Some(b.values.len()) {
        return Err(Error::ShapeMismatch {
            expected: b.rows.saturating_mul(b.cols),
            actual: b.values.len(),
        });
    }
    // Bound the largest possible signed-byte dot product before entering the kernel.
    if a.cols > i32::MAX as usize / (128 * 128) {
        return Err(Error::AccumulatorOverflow);
    }
    let mut out = vec![0_i32; out_len];
    let step = tile.min(a.rows.max(a.cols).max(b.cols).max(1));
    for ii in (0..a.rows).step_by(step) {
        for kk in (0..a.cols).step_by(step) {
            for jj in (0..b.cols).step_by(step) {
                for i in ii..(ii + step).min(a.rows) {
                    for k in kk..(kk + step).min(a.cols) {
                        let av = i32::from(a.values[i * a.cols + k]);
                        for j in jj..(jj + step).min(b.cols) {
                            let idx = i * b.cols + j;
                            out[idx] = out[idx]
                                .checked_add(av * i32::from(b.values[k * b.cols + j]))
                                .ok_or(Error::AccumulatorOverflow)?;
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

impl Matrix {
    pub fn new(rows: usize, cols: usize, values: Vec<f32>) -> Result<Self, Error> {
        if rows.checked_mul(cols) != Some(values.len()) {
            return Err(Error::ShapeMismatch {
                expected: rows.saturating_mul(cols),
                actual: values.len(),
            });
        }
        for (index, value) in values.iter().enumerate() {
            if !value.is_finite() {
                return Err(Error::NonFiniteInput { index });
            }
        }
        Ok(Self { rows, cols, values })
    }
}

/// Computes A*B in i32 accumulators, checking each addition, then dequantizes
/// each result using the corresponding row scales and the per-tensor B scale.
pub fn matmul_blocked(a: &Quantized, b: &Quantized, block: usize) -> Result<Matrix, Error> {
    if block == 0 {
        return Err(Error::InvalidBlockSize);
    }
    if a.cols != b.rows {
        return Err(Error::DimensionMismatch {
            left_cols: a.cols,
            right_rows: b.rows,
        });
    }
    if a.values.len() != a.rows.saturating_mul(a.cols) {
        return Err(Error::ShapeMismatch {
            expected: a.rows.saturating_mul(a.cols),
            actual: a.values.len(),
        });
    }
    if b.values.len() != b.rows.saturating_mul(b.cols) {
        return Err(Error::ShapeMismatch {
            expected: b.rows.saturating_mul(b.cols),
            actual: b.values.len(),
        });
    }
    if a.scales.len() != 1 && a.scales.len() != a.rows {
        return Err(Error::ShapeMismatch {
            expected: a.rows,
            actual: a.scales.len(),
        });
    }
    if b.scales.len() != 1 && b.scales.len() != b.rows {
        return Err(Error::ShapeMismatch {
            expected: 1,
            actual: b.scales.len(),
        });
    }
    if b.scales.len() != 1 {
        return Err(Error::ShapeMismatch {
            expected: 1,
            actual: b.scales.len(),
        });
    }
    let mut out = vec![0.0; a.rows.saturating_mul(b.cols)];
    for ii in (0..a.rows).step_by(block) {
        for jj in (0..b.cols).step_by(block) {
            for i in ii..(ii + block).min(a.rows) {
                for j in jj..(jj + block).min(b.cols) {
                    let mut acc: i32 = 0;
                    for k in 0..a.cols {
                        let product = i32::from(a.values[i * a.cols + k])
                            * i32::from(b.values[k * b.cols + j]);
                        acc = acc.checked_add(product).ok_or(Error::AccumulatorOverflow)?;
                    }
                    out[i * b.cols + j] = acc as f32
                        * a.scales[if a.scales.len() == 1 { 0 } else { i }]
                        * b.scales[0];
                }
            }
        }
    }
    Matrix::new(a.rows, b.cols, out)
}

pub fn matmul_f32(a: &Matrix, b: &Matrix) -> Result<Matrix, Error> {
    if a.cols != b.rows {
        return Err(Error::DimensionMismatch {
            left_cols: a.cols,
            right_rows: b.rows,
        });
    }
    let mut out = vec![0.0; a.rows.saturating_mul(b.cols)];
    for i in 0..a.rows {
        for j in 0..b.cols {
            let mut sum = 0.0;
            for k in 0..a.cols {
                sum += a.values[i * a.cols + k] * b.values[k * b.cols + j];
            }
            out[i * b.cols + j] = sum;
        }
    }
    Matrix::new(a.rows, b.cols, out)
}

/// Computes a high-precision reference product from f32 inputs using f64
/// multiplication and accumulation.
pub fn matmul_f64_reference(a: &Matrix, b: &Matrix) -> Result<Vec<f64>, Error> {
    if a.cols != b.rows {
        return Err(Error::DimensionMismatch {
            left_cols: a.cols,
            right_rows: b.rows,
        });
    }
    let len = a
        .rows
        .checked_mul(b.cols)
        .ok_or(Error::AccumulatorOverflow)?;
    let mut out = vec![0.0_f64; len];
    for i in 0..a.rows {
        for j in 0..b.cols {
            let mut sum = 0.0_f64;
            for k in 0..a.cols {
                sum += f64::from(a.values[i * a.cols + k]) * f64::from(b.values[k * b.cols + j]);
            }
            out[i * b.cols + j] = sum;
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ErrorMetrics {
    pub max_absolute_error: f64,
    pub mean_absolute_error: f64,
    pub mean_squared_error: f64,
    pub max_relative_error: f64,
    pub mean_relative_error: f64,
}

pub fn profile_error(actual: &Matrix, reference: &Matrix) -> Result<ErrorMetrics, Error> {
    if actual.rows.checked_mul(actual.cols) != Some(actual.values.len())
        || reference.rows != actual.rows
        || reference.cols != actual.cols
        || reference.values.len() != actual.values.len()
    {
        return Err(Error::DimensionMismatch {
            left_cols: actual.values.len(),
            right_rows: reference.values.len(),
        });
    }
    if actual.values.is_empty() {
        return Ok(ErrorMetrics {
            max_absolute_error: 0.0,
            mean_absolute_error: 0.0,
            mean_squared_error: 0.0,
            max_relative_error: 0.0,
            mean_relative_error: 0.0,
        });
    }
    let mut max_abs: f64 = 0.0;
    let mut abs_sum = 0.0;
    let mut mse = 0.0;
    let mut max_rel: f64 = 0.0;
    let mut rel = 0.0;
    for (&x, &y) in actual.values.iter().zip(&reference.values) {
        let d = (f64::from(x) - f64::from(y)).abs();
        max_abs = max_abs.max(d);
        abs_sum += d;
        mse += d * d;
        let relative = d / f64::from(y).abs().max(f64::EPSILON);
        max_rel = max_rel.max(relative);
        rel += relative;
    }
    let n = actual.values.len() as f64;
    Ok(ErrorMetrics {
        max_absolute_error: max_abs,
        mean_absolute_error: abs_sum / n,
        mean_squared_error: mse / n,
        max_relative_error: max_rel,
        mean_relative_error: rel / n,
    })
}

/// Profiles errors for f32 kernel output against an f64 reference product.
pub fn profile_error_f64(actual: &Matrix, reference: &[f64]) -> Result<ErrorMetrics, Error> {
    if actual.rows.checked_mul(actual.cols) != Some(actual.values.len())
        || actual.values.len() != reference.len()
    {
        return Err(Error::ShapeMismatch {
            expected: actual.rows.saturating_mul(actual.cols),
            actual: reference.len(),
        });
    }
    if actual.values.is_empty() {
        return Ok(ErrorMetrics {
            max_absolute_error: 0.0,
            mean_absolute_error: 0.0,
            mean_squared_error: 0.0,
            max_relative_error: 0.0,
            mean_relative_error: 0.0,
        });
    }
    let mut max_abs: f64 = 0.0;
    let mut abs_sum = 0.0;
    let mut mse = 0.0;
    let mut max_rel: f64 = 0.0;
    let mut rel = 0.0;
    for (&x, &y) in actual.values.iter().zip(reference) {
        let d = (f64::from(x) - y).abs();
        max_abs = max_abs.max(d);
        abs_sum += d;
        mse += d * d;
        let relative = d / y.abs().max(f64::EPSILON);
        max_rel = max_rel.max(relative);
        rel += relative;
    }
    let n = actual.values.len() as f64;
    Ok(ErrorMetrics {
        max_absolute_error: max_abs,
        mean_absolute_error: abs_sum / n,
        mean_squared_error: mse / n,
        max_relative_error: max_rel,
        mean_relative_error: rel / n,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn f64_reference_preserves_precision_and_reports_error_summaries() {
        let a = Matrix::new(1, 2, vec![16_777_216.0, 1.0]).unwrap();
        let b = Matrix::new(2, 1, vec![1.0, 1.0]).unwrap();
        let reference = matmul_f64_reference(&a, &b).unwrap();
        assert_eq!(reference, vec![16_777_217.0]);

        let actual = Matrix::new(1, 1, vec![16_777_216.0]).unwrap();
        let metrics = profile_error_f64(&actual, &reference).unwrap();
        assert_eq!(metrics.max_absolute_error, 1.0);
        assert_eq!(metrics.mean_absolute_error, 1.0);
        assert_eq!(metrics.max_relative_error, 1.0 / 16_777_217.0);
        assert_eq!(metrics.mean_relative_error, metrics.max_relative_error);
    }

    #[test]
    fn quantization_and_blocked_product_match_integer_reference() {
        let av = vec![1.0, -2.0, 0.5, 3.0, 1.0, -1.0];
        let bv = vec![2.0, -1.0, 0.0, 4.0, -3.0, 2.0];
        let a = quantize_per_row(&av, 2, 3).unwrap();
        let b = quantize_per_tensor(&bv, 3, 2).unwrap();
        let got = matmul_blocked(&a, &b, 2).unwrap();
        let mut refv = vec![0.0; 4];
        for i in 0..2 {
            for j in 0..2 {
                let acc: i32 = (0..3)
                    .map(|k| i32::from(a.values[i * 3 + k]) * i32::from(b.values[k * 2 + j]))
                    .sum();
                refv[i * 2 + j] = acc as f32 * a.scales[i] * b.scales[0];
            }
        }
        assert_eq!(got.values, refv);
        let reference = matmul_f32(
            &Matrix::new(2, 3, av).unwrap(),
            &Matrix::new(3, 2, bv).unwrap(),
        )
        .unwrap();
        assert!(profile_error(&got, &reference)
            .unwrap()
            .max_absolute_error
            .is_finite());
    }
    #[test]
    fn rejects_bad_inputs_and_shapes() {
        assert!(matches!(
            quantize_per_tensor(&[f32::NAN], 1, 1),
            Err(Error::NonFiniteInput { .. })
        ));
        assert!(matches!(
            quantize_per_row(&[1.0], 1, 2),
            Err(Error::ShapeMismatch { .. })
        ));
        let q = quantize_per_tensor(&[1.0], 1, 1).unwrap();
        assert!(matches!(
            matmul_blocked(&q, &q, 0),
            Err(Error::InvalidBlockSize)
        ));
    }

    #[test]
    fn integer_kernels_match_for_non_square_shapes() {
        let a = IntMatrix::new(
            3,
            5,
            vec![1, -2, 3, 4, -5, 6, 7, -8, 9, 10, 11, 12, -13, 14, 15],
        )
        .unwrap();
        let b = IntMatrix::new(5, 2, vec![2, 1, -3, 4, 5, -6, 7, 8, -9, 10]).unwrap();
        assert_eq!(
            matmul_i8_reference(&a, &b).unwrap(),
            matmul_i8_tiled(&a, &b, 2).unwrap()
        );
    }
}
