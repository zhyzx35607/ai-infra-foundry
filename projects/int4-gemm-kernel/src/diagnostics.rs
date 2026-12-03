use std::error::Error as StdError;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ErrorStats {
    pub max_abs: f64,
    pub mean_abs: f64,
    pub p50_abs: f64,
    pub p90_abs: f64,
    pub p99_abs: f64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ErrorStatsError {
    EmptyInput,
    LengthMismatch { actual: usize, expected: usize },
    NonFiniteValue { index: usize },
}

impl fmt::Display for ErrorStatsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => formatter.write_str("cannot compare empty outputs"),
            Self::LengthMismatch { actual, expected } => {
                write!(formatter, "output has {actual} values, expected {expected}")
            }
            Self::NonFiniteValue { index } => {
                write!(formatter, "output value at index {index} is not finite")
            }
        }
    }
}

impl StdError for ErrorStatsError {}

/// Compare output vectors using absolute-error maximum, mean, and percentiles.
/// Percentiles use nearest-rank selection over sorted absolute errors.
pub fn compare(actual: &[f32], expected: &[f32]) -> Result<ErrorStats, ErrorStatsError> {
    if actual.len() != expected.len() {
        return Err(ErrorStatsError::LengthMismatch {
            actual: actual.len(),
            expected: expected.len(),
        });
    }
    if actual.is_empty() {
        return Err(ErrorStatsError::EmptyInput);
    }
    let mut errors = Vec::with_capacity(actual.len());
    for (index, (actual_value, expected_value)) in actual.iter().zip(expected).enumerate() {
        if !actual_value.is_finite() || !expected_value.is_finite() {
            return Err(ErrorStatsError::NonFiniteValue { index });
        }
        errors.push((f64::from(*actual_value) - f64::from(*expected_value)).abs());
    }
    errors.sort_by(f64::total_cmp);
    let mean_abs = errors.iter().sum::<f64>() / errors.len() as f64;
    let percentile = |percent: usize| {
        let rank = errors.len().saturating_mul(percent).div_ceil(100).max(1);
        errors[rank - 1]
    };
    Ok(ErrorStats {
        max_abs: *errors.last().expect("nonempty checked"),
        mean_abs,
        p50_abs: percentile(50),
        p90_abs: percentile(90),
        p99_abs: percentile(99),
    })
}
