//! Float-sample range functions pinned to Prometheus v2.55.0 semantics.
//!
//! Callers provide timestamp-ordered samples. The input is bounded to the
//! Prometheus range selector `(evaluation-range, evaluation]` before it is
//! evaluated. Explicit stale markers are omitted from range-function input,
//! matching Prometheus range-vector handling. A window containing stale
//! markers but no float samples produces a stale-series result. NaNs and
//! infinities are reported only when a function consumes them: extrapolated
//! functions consume all selected floats, `irate` consumes the last two, and
//! `last_over_time` consumes the last float.

use std::fmt;
use std::str::FromStr;

use crate::model::{RangeWindow, Sample, SampleValue};

/// Supported float-sample functions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RangeFunction {
    Rate,
    Increase,
    Delta,
    Irate,
    LastOverTime,
}

impl fmt::Display for RangeFunction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Rate => "rate",
            Self::Increase => "increase",
            Self::Delta => "delta",
            Self::Irate => "irate",
            Self::LastOverTime => "last_over_time",
        })
    }
}

impl FromStr for RangeFunction {
    type Err = ParseRangeFunctionError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "rate" => Ok(Self::Rate),
            "increase" => Ok(Self::Increase),
            "delta" => Ok(Self::Delta),
            "irate" => Ok(Self::Irate),
            "last_over_time" => Ok(Self::LastOverTime),
            _ => Err(ParseRangeFunctionError(value.to_owned())),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseRangeFunctionError(String);

impl fmt::Display for ParseRangeFunctionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "unsupported range function {:?}; expected rate, increase, delta, irate, or last_over_time",
            self.0
        )
    }
}

impl std::error::Error for ParseRangeFunctionError {}

/// A function result or one of the range-kernel's explicit non-value states.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EvalOutcome {
    Value(f64),
    InsufficientSamples,
    StaleSeries,
    NonFiniteInput,
    InvalidWindow,
}

/// Evaluate one range function over a sorted sample slice.
///
/// Samples are filtered with the selector's left-open, right-closed bounds.
/// For `rate`, `increase`, and `delta`, boundary extrapolation follows
/// Prometheus v2.55.0's float `extrapolatedRate` algorithm. `irate` uses the
/// final two samples without extrapolation, and `last_over_time` returns the
/// final float sample in the selected window.
pub fn evaluate_range(
    function: RangeFunction,
    samples: &[Sample],
    window: RangeWindow,
) -> EvalOutcome {
    if window.end_inclusive_ms <= window.start_exclusive_ms {
        return EvalOutcome::InvalidWindow;
    }

    let selected_start =
        samples.partition_point(|sample| sample.timestamp_ms <= window.start_exclusive_ms);
    let selected_end =
        samples.partition_point(|sample| sample.timestamp_ms <= window.end_inclusive_ms);
    if selected_start > selected_end {
        return EvalOutcome::InvalidWindow;
    }
    let selected = &samples[selected_start..selected_end];
    let contains_stale = selected
        .iter()
        .any(|sample| matches!(sample.value, SampleValue::Stale));
    let float_count = selected
        .iter()
        .filter(|sample| matches!(sample.value, SampleValue::Float(_)))
        .count();

    if contains_stale && float_count == 0 {
        return EvalOutcome::StaleSeries;
    }

    match function {
        RangeFunction::Rate => extrapolated_value(selected, window, true, true),
        RangeFunction::Increase => extrapolated_value(selected, window, true, false),
        RangeFunction::Delta => extrapolated_value(selected, window, false, false),
        RangeFunction::Irate => irate_value(selected),
        RangeFunction::LastOverTime => last_over_time_value(selected),
    }
}

fn extrapolated_value(
    samples: &[Sample],
    window: RangeWindow,
    is_counter: bool,
    divide_by_range: bool,
) -> EvalOutcome {
    if samples.len() < 2 {
        return EvalOutcome::InsufficientSamples;
    }

    let first_sample = samples
        .iter()
        .find(|sample| matches!(sample.value, SampleValue::Float(_)));
    let last_sample = samples
        .iter()
        .rev()
        .find(|sample| matches!(sample.value, SampleValue::Float(_)));
    let float_count = samples
        .iter()
        .filter(|sample| matches!(sample.value, SampleValue::Float(_)))
        .count();
    if float_count < 2 {
        return EvalOutcome::InsufficientSamples;
    }

    let Some(first_sample) = first_sample else {
        return EvalOutcome::InsufficientSamples;
    };
    let Some(last_sample) = last_sample else {
        return EvalOutcome::InsufficientSamples;
    };
    let Some(first_value) = float_value(first_sample) else {
        return EvalOutcome::NonFiniteInput;
    };
    let Some(last_value) = float_value(last_sample) else {
        return EvalOutcome::NonFiniteInput;
    };

    let first_timestamp = first_sample.timestamp_ms;
    let last_timestamp = last_sample.timestamp_ms;
    let sampled_interval = seconds_between(first_timestamp, last_timestamp);
    let range_duration = seconds_between(window.start_exclusive_ms, window.end_inclusive_ms);
    if sampled_interval <= 0.0 || range_duration <= 0.0 {
        return EvalOutcome::InvalidWindow;
    }

    let mut result = last_value - first_value;
    if is_counter {
        let mut previous = first_value;
        for sample in samples {
            let SampleValue::Float(current) = sample.value else {
                continue;
            };
            if !current.is_finite() {
                return EvalOutcome::NonFiniteInput;
            }
            if current < previous {
                result += previous;
            }
            previous = current;
        }
    } else if samples
        .iter()
        .any(|sample| matches!(sample.value, SampleValue::Float(value) if !value.is_finite()))
    {
        return EvalOutcome::NonFiniteInput;
    }

    let average_sample_interval = sampled_interval / (float_count - 1) as f64;
    let extrapolation_threshold = average_sample_interval * 1.1;
    let duration_to_start = seconds_between(window.start_exclusive_ms, first_timestamp);
    let duration_to_end = seconds_between(last_timestamp, window.end_inclusive_ms);
    let mut extrapolate_to_start = if duration_to_start >= extrapolation_threshold {
        average_sample_interval / 2.0
    } else {
        duration_to_start
    };
    let extrapolate_to_end = if duration_to_end >= extrapolation_threshold {
        average_sample_interval / 2.0
    } else {
        duration_to_end
    };

    if is_counter && result > 0.0 && first_value >= 0.0 {
        let duration_to_zero = sampled_interval * (first_value / result);
        if duration_to_zero < extrapolate_to_start {
            extrapolate_to_start = duration_to_zero;
        }
    }

    let factor = (sampled_interval + extrapolate_to_start + extrapolate_to_end) / sampled_interval;
    let mut value = result * factor;
    if divide_by_range {
        value /= range_duration;
    }
    if value.is_finite() {
        EvalOutcome::Value(value)
    } else {
        EvalOutcome::NonFiniteInput
    }
}

fn irate_value(samples: &[Sample]) -> EvalOutcome {
    let mut floats = samples
        .iter()
        .filter(|sample| matches!(sample.value, SampleValue::Float(_)))
        .rev();
    let Some(current_sample) = floats.next() else {
        return EvalOutcome::InsufficientSamples;
    };
    let Some(previous_sample) = floats.next() else {
        return EvalOutcome::InsufficientSamples;
    };
    let Some(previous) = float_value(previous_sample) else {
        return EvalOutcome::NonFiniteInput;
    };
    let Some(current) = float_value(current_sample) else {
        return EvalOutcome::NonFiniteInput;
    };
    let elapsed = seconds_between(previous_sample.timestamp_ms, current_sample.timestamp_ms);
    if elapsed <= 0.0 {
        return EvalOutcome::InvalidWindow;
    }

    let delta = if current < previous {
        current
    } else {
        current - previous
    };
    let value = delta / elapsed;
    if value.is_finite() {
        EvalOutcome::Value(value)
    } else {
        EvalOutcome::NonFiniteInput
    }
}

fn last_over_time_value(samples: &[Sample]) -> EvalOutcome {
    let Some(sample) = samples
        .iter()
        .rev()
        .find(|sample| matches!(sample.value, SampleValue::Float(_)))
    else {
        return EvalOutcome::InsufficientSamples;
    };
    float_value(sample).map_or(EvalOutcome::NonFiniteInput, EvalOutcome::Value)
}

fn float_value(sample: &Sample) -> Option<f64> {
    match sample.value {
        SampleValue::Float(value) if value.is_finite() => Some(value),
        SampleValue::Float(_) | SampleValue::Stale => None,
    }
}

fn seconds_between(start_ms: i64, end_ms: i64) -> f64 {
    ((i128::from(end_ms) - i128::from(start_ms)) as f64) / 1_000.0
}

#[cfg(test)]
mod tests {
    use super::{evaluate_range, EvalOutcome, RangeFunction};
    use crate::model::{RangeWindow, Sample, SampleValue};

    fn float(timestamp_ms: i64, value: f64) -> Sample {
        Sample {
            timestamp_ms,
            value: SampleValue::Float(value),
        }
    }

    #[test]
    fn extrapolated_counter_functions_account_for_resets_and_boundaries() {
        let samples = [
            float(0, 0.0),
            float(10_000, 10.0),
            float(20_000, 3.0),
            float(30_000, 8.0),
        ];
        let window = RangeWindow::new(-1_000, 40_000).unwrap();
        assert_eq!(
            evaluate_range(RangeFunction::Increase, &samples, window),
            EvalOutcome::Value(24.0)
        );
        let EvalOutcome::Value(rate) = evaluate_range(RangeFunction::Rate, &samples, window) else {
            panic!("expected a finite rate")
        };
        assert!((rate - 24.0 / 41.0).abs() < 1e-12);
    }

    #[test]
    fn boundaries_stale_markers_and_nonfinite_values_are_explicit() {
        let samples = [
            float(10, 1.0),
            Sample {
                timestamp_ms: 20,
                value: SampleValue::Stale,
            },
            float(30, 3.0),
            float(40, f64::INFINITY),
        ];
        assert_eq!(
            evaluate_range(
                RangeFunction::LastOverTime,
                &samples,
                RangeWindow::new(20, 30).unwrap()
            ),
            EvalOutcome::Value(3.0)
        );
        assert_eq!(
            evaluate_range(
                RangeFunction::LastOverTime,
                &samples,
                RangeWindow::new(10, 30).unwrap()
            ),
            EvalOutcome::Value(3.0)
        );
        assert_eq!(
            evaluate_range(
                RangeFunction::LastOverTime,
                &samples,
                RangeWindow::new(10, 20).unwrap()
            ),
            EvalOutcome::StaleSeries
        );
        assert_eq!(
            evaluate_range(
                RangeFunction::LastOverTime,
                &samples,
                RangeWindow::new(30, 40).unwrap()
            ),
            EvalOutcome::NonFiniteInput
        );
    }

    #[test]
    fn irate_uses_last_pair_and_resets_to_current_counter_value() {
        let samples = [float(0, 100.0), float(1_000, 125.0), float(3_000, 4.0)];
        assert_eq!(
            evaluate_range(
                RangeFunction::Irate,
                &samples,
                RangeWindow::new(-1, 3_000).unwrap()
            ),
            EvalOutcome::Value(2.0)
        );
    }

    #[test]
    fn too_few_samples_have_an_explicit_status() {
        let sample = [float(10, 1.0)];
        assert_eq!(
            evaluate_range(
                RangeFunction::Delta,
                &sample,
                RangeWindow::new(0, 20).unwrap()
            ),
            EvalOutcome::InsufficientSamples
        );
    }

    #[test]
    fn nonfinite_status_depends_on_samples_consumed_by_the_function() {
        let samples = [
            float(0, f64::NAN),
            float(1_000, 5.0),
            float(2_000, 7.0),
            float(3_000, 11.0),
        ];
        let window = RangeWindow::new(-1, 3_000).unwrap();
        assert_eq!(
            evaluate_range(RangeFunction::LastOverTime, &samples, window),
            EvalOutcome::Value(11.0)
        );
        assert_eq!(
            evaluate_range(RangeFunction::Irate, &samples, window),
            EvalOutcome::Value(4.0)
        );
        assert_eq!(
            evaluate_range(RangeFunction::Delta, &samples, window),
            EvalOutcome::NonFiniteInput
        );
    }
}
