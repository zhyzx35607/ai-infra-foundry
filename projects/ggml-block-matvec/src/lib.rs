//! Scalar CPU kernels for the GGML Q4_0 and Q8_0 block encodings.
//!
//! Each block covers 32 values. Q4_0 stores a little-endian IEEE-754 binary16
//! scale followed by 16 bytes containing low-nibble values for lanes 0..16 and
//! high-nibble values for lanes 16..32; each 4-bit value is centered by 8.
//! Q8_0 stores the same scale followed by 32 signed 8-bit values. Matrix blocks
//! are laid out row-major, and the number of columns must be a multiple of 32.

use std::error::Error;
use std::fmt;
use std::thread;

pub const BLOCK_LEN: usize = 32;
pub const Q4_0_BLOCK_BYTES: usize = 18;
pub const Q8_0_BLOCK_BYTES: usize = 34;
pub const MAX_ELEMENTS: usize = 16 * 1024 * 1024;
pub const MAX_WORKERS: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuantFormat {
    Q4_0,
    Q8_0,
}

impl QuantFormat {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Q4_0 => "Q4_0",
            Self::Q8_0 => "Q8_0",
        }
    }

    pub const fn block_bytes(self) -> usize {
        match self {
            Self::Q4_0 => Q4_0_BLOCK_BYTES,
            Self::Q8_0 => Q8_0_BLOCK_BYTES,
        }
    }

    /// Convert a GGML type id. GGML assigns 2 to Q4_0 and 8 to Q8_0.
    pub fn from_ggml_type_id(type_id: u32) -> Result<Self, MatvecError> {
        match type_id {
            2 => Ok(Self::Q4_0),
            8 => Ok(Self::Q8_0),
            other => Err(MatvecError::UnsupportedFormatId(other)),
        }
    }

    pub fn from_name(name: &str) -> Result<Self, MatvecError> {
        match name {
            "Q4_0" => Ok(Self::Q4_0),
            "Q8_0" => Ok(Self::Q8_0),
            other => Err(MatvecError::UnsupportedFormatName(other.to_owned())),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MatvecError {
    InvalidShape {
        rows: usize,
        cols: usize,
    },
    ShapeTooLarge {
        rows: usize,
        cols: usize,
        max_elements: usize,
    },
    InvalidWeightsLength {
        expected: usize,
        actual: usize,
    },
    InvalidVectorLength {
        expected: usize,
        actual: usize,
    },
    InvalidWorkerCount {
        workers: usize,
        max_workers: usize,
    },
    InvalidScale {
        block_index: usize,
    },
    NonFiniteVectorValue {
        index: usize,
    },
    UnsupportedFormatId(u32),
    UnsupportedFormatName(String),
    WorkerPanicked,
}

impl fmt::Display for MatvecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidShape { rows, cols } => write!(
                formatter,
                "invalid matrix shape {rows}x{cols}; dimensions must be nonzero and columns divisible by {BLOCK_LEN}"
            ),
            Self::ShapeTooLarge {
                rows,
                cols,
                max_elements,
            } => write!(
                formatter,
                "matrix shape {rows}x{cols} exceeds the {max_elements}-element limit"
            ),
            Self::InvalidWeightsLength { expected, actual } => write!(
                formatter,
                "packed weights have {actual} bytes; expected exactly {expected}"
            ),
            Self::InvalidVectorLength { expected, actual } => write!(
                formatter,
                "input vector has {actual} values; expected exactly {expected}"
            ),
            Self::InvalidWorkerCount {
                workers,
                max_workers,
            } => write!(
                formatter,
                "worker count {workers} is invalid; choose 1..={max_workers}"
            ),
            Self::InvalidScale { block_index } => write!(
                formatter,
                "block {block_index} contains a non-finite binary16 scale"
            ),
            Self::NonFiniteVectorValue { index } => {
                write!(formatter, "input vector value {index} is not finite")
            }
            Self::UnsupportedFormatId(type_id) => {
                write!(formatter, "GGML type id {type_id} is unsupported")
            }
            Self::UnsupportedFormatName(name) => {
                write!(formatter, "quantization format {name:?} is unsupported")
            }
            Self::WorkerPanicked => formatter.write_str("a row worker panicked"),
        }
    }
}

impl Error for MatvecError {}

#[derive(Clone, Copy)]
struct ValidatedShape {
    rows: usize,
    cols: usize,
    blocks_per_row: usize,
    elements: usize,
}

fn validate_shape(rows: usize, cols: usize) -> Result<ValidatedShape, MatvecError> {
    if rows == 0 || cols == 0 || !cols.is_multiple_of(BLOCK_LEN) {
        return Err(MatvecError::InvalidShape { rows, cols });
    }
    let elements = rows
        .checked_mul(cols)
        .filter(|count| *count <= MAX_ELEMENTS)
        .ok_or(MatvecError::ShapeTooLarge {
            rows,
            cols,
            max_elements: MAX_ELEMENTS,
        })?;
    Ok(ValidatedShape {
        rows,
        cols,
        blocks_per_row: cols / BLOCK_LEN,
        elements,
    })
}

fn validate_packed_weights(
    format: QuantFormat,
    weights: &[u8],
    rows: usize,
    cols: usize,
) -> Result<ValidatedShape, MatvecError> {
    let shape = validate_shape(rows, cols)?;
    let block_count = shape.elements / BLOCK_LEN;
    let expected_bytes = block_count * format.block_bytes();
    if weights.len() != expected_bytes {
        return Err(MatvecError::InvalidWeightsLength {
            expected: expected_bytes,
            actual: weights.len(),
        });
    }
    for (block_index, block) in weights.chunks_exact(format.block_bytes()).enumerate() {
        let scale = read_scale(block);
        if !scale.is_finite() {
            return Err(MatvecError::InvalidScale { block_index });
        }
    }
    Ok(shape)
}

fn validate_vector(vector: &[f32], cols: usize) -> Result<(), MatvecError> {
    if vector.len() != cols {
        return Err(MatvecError::InvalidVectorLength {
            expected: cols,
            actual: vector.len(),
        });
    }
    if let Some((index, _)) = vector
        .iter()
        .enumerate()
        .find(|(_, value)| !value.is_finite())
    {
        return Err(MatvecError::NonFiniteVectorValue { index });
    }
    Ok(())
}

fn read_scale(block: &[u8]) -> f32 {
    let bits = u16::from_le_bytes([block[0], block[1]]);
    f16_to_f32(bits)
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exponent = (bits >> 10) & 0x1f;
    let fraction = u32::from(bits & 0x03ff);
    let float_bits = match exponent {
        0 if fraction == 0 => sign,
        0 => {
            let mut significand = fraction;
            let mut unbiased_exponent = -14i32;
            while significand & 0x0400 == 0 {
                significand <<= 1;
                unbiased_exponent -= 1;
            }
            significand &= 0x03ff;
            let float_exponent = (unbiased_exponent + 127) as u32;
            sign | (float_exponent << 23) | (significand << 13)
        }
        0x1f => sign | 0x7f80_0000 | (fraction << 13),
        _ => {
            let float_exponent = u32::from(exponent) + 112;
            sign | (float_exponent << 23) | (fraction << 13)
        }
    };
    f32::from_bits(float_bits)
}

fn dequantize_block(format: QuantFormat, block: &[u8], output: &mut [f32]) {
    let scale = read_scale(block);
    match format {
        QuantFormat::Q4_0 => {
            let packed = &block[2..];
            for lane in 0..(BLOCK_LEN / 2) {
                let byte = packed[lane];
                output[lane] = scale * (f32::from(byte & 0x0f) - 8.0);
                output[lane + BLOCK_LEN / 2] = scale * (f32::from(byte >> 4) - 8.0);
            }
        }
        QuantFormat::Q8_0 => {
            for lane in 0..BLOCK_LEN {
                output[lane] = scale * (block[2 + lane] as i8 as f32);
            }
        }
    }
}

fn validate_weights_and_vector(
    format: QuantFormat,
    weights: &[u8],
    vector: &[f32],
    rows: usize,
    cols: usize,
) -> Result<ValidatedShape, MatvecError> {
    let shape = validate_packed_weights(format, weights, rows, cols)?;
    validate_vector(vector, cols)?;
    Ok(shape)
}

/// Decode a row-major matrix of packed GGML blocks into row-major `f32`s.
pub fn dequantize_matrix(
    format: QuantFormat,
    weights: &[u8],
    rows: usize,
    cols: usize,
) -> Result<Vec<f32>, MatvecError> {
    let shape = validate_packed_weights(format, weights, rows, cols)?;
    let mut decoded = vec![0.0; shape.elements];
    let block_bytes = format.block_bytes();
    let block_count = shape.elements / BLOCK_LEN;
    for block_index in 0..block_count {
        let byte_start = block_index * block_bytes;
        let block = &weights[byte_start..byte_start + block_bytes];
        let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        let value_start = block_index * BLOCK_LEN;
        match format {
            QuantFormat::Q4_0 => {
                for lane in 0..BLOCK_LEN {
                    let (packed_lane, shift) = if lane < BLOCK_LEN / 2 {
                        (lane, 0)
                    } else {
                        (lane - BLOCK_LEN / 2, 4)
                    };
                    let code = (block[2 + packed_lane] >> shift) & 0x0f;
                    let centered_code = i32::from(code) - 8;
                    decoded[value_start + lane] = scale * centered_code as f32;
                }
            }
            QuantFormat::Q8_0 => {
                for lane in 0..BLOCK_LEN {
                    let signed_code = block[2 + lane] as i8;
                    decoded[value_start + lane] = scale * signed_code as f32;
                }
            }
        }
    }
    Ok(decoded)
}

/// Scalar reference: decode the complete matrix, then multiply each row in order.
pub fn matvec_dequantized_reference(
    format: QuantFormat,
    weights: &[u8],
    vector: &[f32],
    rows: usize,
    cols: usize,
) -> Result<Vec<f32>, MatvecError> {
    let shape = validate_weights_and_vector(format, weights, vector, rows, cols)?;
    let decoded = dequantize_matrix(format, weights, rows, cols)?;
    let mut output = vec![0.0; shape.rows];
    for (row, result) in output.iter_mut().enumerate() {
        let row_start = row * shape.cols;
        let mut sum = 0.0f32;
        for col in 0..shape.cols {
            sum += decoded[row_start + col] * vector[col];
        }
        *result = sum;
    }
    Ok(output)
}

fn dot_row(
    format: QuantFormat,
    weights: &[u8],
    vector: &[f32],
    row: usize,
    cols: usize,
    blocks_per_row: usize,
) -> f32 {
    let block_bytes = format.block_bytes();
    let first_block = row * blocks_per_row;
    let mut sum = 0.0f32;
    let mut block_values = [0.0f32; BLOCK_LEN];
    for block_in_row in 0..blocks_per_row {
        let block_index = first_block + block_in_row;
        let byte_start = block_index * block_bytes;
        dequantize_block(
            format,
            &weights[byte_start..byte_start + block_bytes],
            &mut block_values,
        );
        let col_start = block_in_row * BLOCK_LEN;
        for lane in 0..BLOCK_LEN {
            sum += block_values[lane] * vector[col_start + lane];
        }
    }
    debug_assert_eq!(cols, blocks_per_row * BLOCK_LEN);
    sum
}

/// Multiply a packed matrix by a vector without materializing its full decoded matrix.
///
/// Rows are distributed across scoped workers. Each row is decoded and accumulated
/// from its first column to its last, so a given row has the same result regardless
/// of the worker count.
pub fn matvec_fused(
    format: QuantFormat,
    weights: &[u8],
    vector: &[f32],
    rows: usize,
    cols: usize,
    workers: usize,
) -> Result<Vec<f32>, MatvecError> {
    let shape = validate_weights_and_vector(format, weights, vector, rows, cols)?;
    if workers == 0 || workers > MAX_WORKERS {
        return Err(MatvecError::InvalidWorkerCount {
            workers,
            max_workers: MAX_WORKERS,
        });
    }
    let worker_count = workers.min(rows);
    let rows_per_worker = rows.div_ceil(worker_count);
    let mut output = vec![0.0f32; rows];

    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for (worker_index, output_chunk) in output.chunks_mut(rows_per_worker).enumerate() {
            let first_row = worker_index * rows_per_worker;
            handles.push(scope.spawn(move || {
                for (local_row, result) in output_chunk.iter_mut().enumerate() {
                    *result = dot_row(
                        format,
                        weights,
                        vector,
                        first_row + local_row,
                        shape.cols,
                        shape.blocks_per_row,
                    );
                }
            }));
        }
        for handle in handles {
            if handle.join().is_err() {
                return Err(MatvecError::WorkerPanicked);
            }
        }
        Ok(())
    })?;
    Ok(output)
}
