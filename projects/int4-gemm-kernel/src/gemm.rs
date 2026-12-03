use crate::{checked_elements, validate_nonzero, Error, PackedWeights};

const TILE_M: usize = 16;
const TILE_N: usize = 32;
const TILE_K: usize = 64;

/// Multiply row-major `[M, K]` activations by quantized `[K, N]` weights.
///
/// The blocked path uses cache-sized M/N/K tiles and falls back to the scalar
/// kernel for small matrices. All tails use bounded scalar loops, so no SIMD or
/// alignment assumptions are made.
pub fn matmul(
    input: &[f32],
    weights: &PackedWeights,
    m: usize,
    k: usize,
    n: usize,
) -> Result<Vec<f32>, Error> {
    validate(input, weights, m, k, n)?;
    let output_len = checked_elements(m, n)?;
    if m <= TILE_M && n <= TILE_N && k <= TILE_K {
        return matmul_scalar_validated(input, weights, m, k, n, output_len);
    }

    let mut output = vec![0.0f32; output_len];
    for row_block in (0..m).step_by(TILE_M) {
        let row_end = (row_block + TILE_M).min(m);
        for column_block in (0..n).step_by(TILE_N) {
            let column_end = (column_block + TILE_N).min(n);
            let mut tile = [[0.0f32; TILE_N]; TILE_M];
            for reduction_block in (0..k).step_by(TILE_K) {
                let reduction_end = (reduction_block + TILE_K).min(k);
                let mut decoded_weights = [[0.0f32; TILE_N]; TILE_K];
                for reduction in reduction_block..reduction_end {
                    for column in column_block..column_end {
                        decoded_weights[reduction - reduction_block][column - column_block] =
                            weights.dequantized_at(column, reduction);
                    }
                }
                for reduction in reduction_block..reduction_end {
                    let decoded_row = &decoded_weights[reduction - reduction_block];
                    for row in row_block..row_end {
                        let activation = input[row * k + reduction];
                        for column in column_block..column_end {
                            tile[row - row_block][column - column_block] +=
                                activation * decoded_row[column - column_block];
                        }
                    }
                }
            }
            for row in row_block..row_end {
                let output_start = row * n + column_block;
                let tile_start = row - row_block;
                output[output_start..output_start + column_end - column_block]
                    .copy_from_slice(&tile[tile_start][..column_end - column_block]);
            }
        }
    }
    Ok(output)
}

/// Direct scalar path used for small shapes and as a portable fallback.
pub fn matmul_scalar(
    input: &[f32],
    weights: &PackedWeights,
    m: usize,
    k: usize,
    n: usize,
) -> Result<Vec<f32>, Error> {
    validate(input, weights, m, k, n)?;
    matmul_scalar_validated(input, weights, m, k, n, checked_elements(m, n)?)
}

fn matmul_scalar_validated(
    input: &[f32],
    weights: &PackedWeights,
    m: usize,
    k: usize,
    n: usize,
    output_len: usize,
) -> Result<Vec<f32>, Error> {
    let mut output = vec![0.0f32; output_len];
    for row in 0..m {
        for column in 0..n {
            let mut sum = 0.0f32;
            for reduction in 0..k {
                sum += input[row * k + reduction] * weights.dequantized_at(column, reduction);
            }
            output[row * n + column] = sum;
        }
    }
    Ok(output)
}

fn validate(
    input: &[f32],
    weights: &PackedWeights,
    m: usize,
    k: usize,
    n: usize,
) -> Result<(), Error> {
    validate_nonzero("M", m)?;
    validate_nonzero("K", k)?;
    validate_nonzero("N", n)?;
    if !weights.dimensions_match(k, n) {
        return Err(Error::MatrixShapeMismatch {
            expected_k: k,
            expected_n: n,
            actual_k: weights.k(),
            actual_n: weights.n(),
        });
    }
    let input_len = checked_elements(m, k)?;
    if input.len() != input_len {
        return Err(Error::ShapeMismatch {
            expected: input_len,
            actual: input.len(),
        });
    }
    checked_elements(m, n)?;
    if let Some((index, _)) = input
        .iter()
        .enumerate()
        .find(|(_, value)| !value.is_finite())
    {
        return Err(Error::NonFiniteValue { index });
    }
    weights.validate()
}
