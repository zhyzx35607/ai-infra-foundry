//! Portable CPU matrix multiplication with per-group signed or unsigned INT4 weights.
//!
//! Source weights use row-major `[K, N]` order. Packed nibbles retain that order,
//! while scales and zero points are stored per output channel and K group. Odd
//! group and K tails are supported.

use std::error::Error as StdError;
use std::fmt;

pub mod diagnostics;
pub mod gemm;
pub mod pack;
pub mod reference;

pub use pack::{PackedWeights, QuantizationKind};

/// Errors returned by packing, decoding, and GEMM operations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidDimension {
        name: &'static str,
        value: usize,
    },
    DimensionOverflow,
    ShapeMismatch {
        expected: usize,
        actual: usize,
    },
    MatrixShapeMismatch {
        expected_k: usize,
        expected_n: usize,
        actual_k: usize,
        actual_n: usize,
    },
    InvalidGroupSize,
    InvalidPackedLength {
        expected: usize,
        actual: usize,
    },
    InvalidMetadataLength {
        expected: usize,
        actual: usize,
    },
    InvalidZeroPoint {
        group: usize,
        value: i8,
    },
    InvalidScale {
        group: usize,
    },
    NonFiniteValue {
        index: usize,
    },
    InvalidPadding,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimension { name, value } => {
                write!(formatter, "dimension {name} must be nonzero, got {value}")
            }
            Self::DimensionOverflow => formatter.write_str("matrix dimensions overflow usize"),
            Self::ShapeMismatch { expected, actual } => {
                write!(
                    formatter,
                    "shape contains {actual} values, expected {expected}"
                )
            }
            Self::MatrixShapeMismatch {
                expected_k,
                expected_n,
                actual_k,
                actual_n,
            } => write!(
                formatter,
                "packed matrix has shape [{actual_k}, {actual_n}], expected [{expected_k}, {expected_n}]"
            ),
            Self::InvalidGroupSize => formatter.write_str("group size must be greater than zero"),
            Self::InvalidPackedLength { expected, actual } => write!(
                formatter,
                "packed data has {actual} bytes, expected exactly {expected}"
            ),
            Self::InvalidMetadataLength { expected, actual } => write!(
                formatter,
                "quantization metadata has {actual} entries, expected exactly {expected}"
            ),
            Self::InvalidZeroPoint { group, value } => {
                write!(formatter, "zero point {value} in group {group} is invalid")
            }
            Self::InvalidScale { group } => {
                write!(
                    formatter,
                    "scale in group {group} must be finite and positive"
                )
            }
            Self::NonFiniteValue { index } => {
                write!(formatter, "value at index {index} is not finite")
            }
            Self::InvalidPadding => formatter.write_str("unused high nibble must be zero"),
        }
    }
}

impl StdError for Error {}

pub(crate) fn checked_elements(left: usize, right: usize) -> Result<usize, Error> {
    left.checked_mul(right).ok_or(Error::DimensionOverflow)
}

pub(crate) fn validate_nonzero(name: &'static str, value: usize) -> Result<(), Error> {
    if value == 0 {
        Err(Error::InvalidDimension { name, value })
    } else {
        Ok(())
    }
}
