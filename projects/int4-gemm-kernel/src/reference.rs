use crate::{checked_elements, validate_nonzero, Error};

/// High-precision reference GEMM using original row-major `[K, N]` weights.
///
/// Products and accumulations use f64, with one cast to f32 per output element.
pub fn matmul(
    input: &[f32],
    weights: &[f32],
    m: usize,
    k: usize,
    n: usize,
) -> Result<Vec<f32>, Error> {
    validate_nonzero("M", m)?;
    validate_nonzero("K", k)?;
    validate_nonzero("N", n)?;
    let input_len = checked_elements(m, k)?;
    let weight_len = checked_elements(k, n)?;
    if input.len() != input_len {
        return Err(Error::ShapeMismatch {
            expected: input_len,
            actual: input.len(),
        });
    }
    if weights.len() != weight_len {
        return Err(Error::ShapeMismatch {
            expected: weight_len,
            actual: weights.len(),
        });
    }
    if let Some((index, _)) = input
        .iter()
        .enumerate()
        .find(|(_, value)| !value.is_finite())
    {
        return Err(Error::NonFiniteValue { index });
    }
    if let Some((index, _)) = weights
        .iter()
        .enumerate()
        .find(|(_, value)| !value.is_finite())
    {
        return Err(Error::NonFiniteValue { index });
    }

    let output_len = checked_elements(m, n)?;
    let mut output = vec![0.0f32; output_len];
    for row in 0..m {
        for column in 0..n {
            let mut sum = 0.0f64;
            for reduction in 0..k {
                sum += f64::from(input[row * k + reduction])
                    * f64::from(weights[reduction * n + column]);
            }
            output[row * n + column] = sum as f32;
        }
    }
    Ok(output)
}
