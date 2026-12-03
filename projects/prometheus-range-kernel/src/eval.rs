//! Direct and cursor-based range evaluation for fixed-step query plans.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use crate::functions::{evaluate_range, EvalOutcome, RangeFunction};
use crate::model::{EvalConfig, ModelError, RangeWindow, Series};

/// One function result at one evaluation timestamp.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluationPoint {
    pub timestamp_ms: i64,
    pub outcome: EvalOutcome,
}

/// Results for one label identity across the configured evaluation steps.
#[derive(Clone, Debug, PartialEq)]
pub struct SeriesEvaluation {
    pub labels: BTreeMap<String, String>,
    pub points: Vec<EvaluationPoint>,
}

/// Structural failures that prevent evaluating a query plan.
#[derive(Clone, Debug, PartialEq)]
pub enum EvaluationError {
    InvalidConfiguration(ModelError),
    InvalidWindow(ModelError),
}

impl fmt::Display for EvaluationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfiguration(error) => {
                write!(formatter, "invalid evaluation configuration: {error}")
            }
            Self::InvalidWindow(error) => write!(formatter, "invalid range window: {error}"),
        }
    }
}

impl Error for EvaluationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidConfiguration(error) | Self::InvalidWindow(error) => Some(error),
        }
    }
}

/// Evaluate each step by independently locating its range in the series.
///
/// This is intentionally simple and serves as a reference for the sliding
/// evaluator. Each selector uses `(evaluation-range, evaluation]` bounds.
pub fn evaluate_direct(
    series: &Series,
    function: RangeFunction,
    config: EvalConfig,
    range_ms: i64,
) -> Result<SeriesEvaluation, EvaluationError> {
    validate_config(config)?;

    let mut points = Vec::new();
    for timestamp_ms in config.steps() {
        let window = RangeWindow::ending_at(timestamp_ms, range_ms)
            .map_err(EvaluationError::InvalidWindow)?;
        let samples = series.samples_in(window);
        points.push(EvaluationPoint {
            timestamp_ms,
            outcome: evaluate_range(function, samples, window),
        });
    }

    Ok(SeriesEvaluation {
        labels: series.labels().clone(),
        points,
    })
}

/// Evaluate each step while advancing the selected sample-index bounds.
///
/// Both cursor positions only move forward because evaluation timestamps are
/// ordered and every window has the same positive duration. This reuses the
/// sample positions instead of running a binary search for every step.
pub fn evaluate_sliding(
    series: &Series,
    function: RangeFunction,
    config: EvalConfig,
    range_ms: i64,
) -> Result<SeriesEvaluation, EvaluationError> {
    validate_config(config)?;

    let samples = series.samples();
    let mut first = 0;
    let mut end = 0;
    let mut points = Vec::new();

    for timestamp_ms in config.steps() {
        let window = RangeWindow::ending_at(timestamp_ms, range_ms)
            .map_err(EvaluationError::InvalidWindow)?;

        while first < samples.len() && samples[first].timestamp_ms <= window.start_exclusive_ms {
            first += 1;
        }
        while end < samples.len() && samples[end].timestamp_ms <= window.end_inclusive_ms {
            end += 1;
        }

        points.push(EvaluationPoint {
            timestamp_ms,
            outcome: evaluate_range(function, &samples[first..end], window),
        });
    }

    Ok(SeriesEvaluation {
        labels: series.labels().clone(),
        points,
    })
}

fn validate_config(config: EvalConfig) -> Result<(), EvaluationError> {
    EvalConfig::new(config.start_ms, config.end_ms, config.step_ms)
        .map(|_| ())
        .map_err(EvaluationError::InvalidConfiguration)
}

#[cfg(test)]
mod tests {
    use super::{evaluate_direct, evaluate_sliding};
    use crate::functions::RangeFunction;
    use crate::model::{EvalConfig, Sample, SampleValue, Series};
    use std::collections::BTreeMap;

    fn sample(timestamp_ms: i64, value: f64) -> Sample {
        Sample {
            timestamp_ms,
            value: SampleValue::Float(value),
        }
    }

    #[test]
    fn sliding_cursor_matches_direct_windows_across_scrape_gaps_and_stale_markers() {
        let series = Series::new(
            BTreeMap::from([(String::from("job"), String::from("api"))]),
            vec![
                sample(0, 1.0),
                sample(10, 2.0),
                Sample {
                    timestamp_ms: 20,
                    value: SampleValue::Stale,
                },
                sample(50, 7.0),
                sample(60, 9.0),
            ],
        )
        .unwrap();
        let config = EvalConfig::new(20, 70, 10).unwrap();

        for function in [
            RangeFunction::Rate,
            RangeFunction::Increase,
            RangeFunction::Delta,
            RangeFunction::Irate,
            RangeFunction::LastOverTime,
        ] {
            assert_eq!(
                evaluate_sliding(&series, function, config, 30).unwrap(),
                evaluate_direct(&series, function, config, 30).unwrap()
            );
        }
    }

    #[test]
    fn windows_are_left_open_and_right_closed() {
        let series = Series::new(
            BTreeMap::new(),
            vec![sample(0, 3.0), sample(10, 6.0), sample(20, 12.0)],
        )
        .unwrap();
        let config = EvalConfig::new(20, 20, 10).unwrap();
        let result = evaluate_sliding(&series, RangeFunction::Delta, config, 20).unwrap();
        assert_eq!(result.points[0].timestamp_ms, 20);
        assert_eq!(
            result.points[0].outcome,
            crate::functions::EvalOutcome::Value(12.0)
        );
    }
}
