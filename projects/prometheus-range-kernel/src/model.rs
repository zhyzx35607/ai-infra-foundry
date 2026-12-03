//! Validated timestamped series and evaluation-window types.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::ops::Range;

/// One timestamped sample. `Stale` is an explicit marker and is distinct from
/// every floating-point value, including NaN.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub timestamp_ms: i64,
    pub value: SampleValue,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SampleValue {
    Float(f64),
    Stale,
}

/// A series is identified by its complete, sorted label set.
///
/// Samples are kept private so callers cannot invalidate their strict ordering
/// after construction.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    labels: BTreeMap<String, String>,
    samples: Vec<Sample>,
}

impl Series {
    pub fn new(labels: BTreeMap<String, String>, samples: Vec<Sample>) -> Result<Self, ModelError> {
        for (index, pair) in samples.windows(2).enumerate() {
            if pair[0].timestamp_ms >= pair[1].timestamp_ms {
                return Err(ModelError::TimestampsNotStrictlyIncreasing {
                    previous_index: index,
                    previous_ms: pair[0].timestamp_ms,
                    next_index: index + 1,
                    next_ms: pair[1].timestamp_ms,
                });
            }
        }
        Ok(Self { labels, samples })
    }

    pub fn labels(&self) -> &BTreeMap<String, String> {
        &self.labels
    }

    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Return the sample-index interval selected by a left-open, right-closed
    /// range. The indices can be used directly to borrow the matching slice.
    pub fn range_indices(&self, window: RangeWindow) -> Range<usize> {
        let first = self
            .samples
            .partition_point(|sample| sample.timestamp_ms <= window.start_exclusive_ms);
        let end = self
            .samples
            .partition_point(|sample| sample.timestamp_ms <= window.end_inclusive_ms);
        first..end
    }

    pub fn samples_in(&self, window: RangeWindow) -> &[Sample] {
        &self.samples[self.range_indices(window)]
    }

    /// Create a reusable forward-only cursor over this series.
    pub fn cursor(&self) -> RangeCursor<'_> {
        RangeCursor::new(self)
    }
}

/// A bounded, reusable cursor over ordered samples. Each selection borrows
/// only the sample slice inside its range and advances both indices in O(1)
/// amortized time across monotonically advancing windows.
pub struct RangeCursor<'a> {
    samples: &'a [Sample],
    first: usize,
    end: usize,
    previous_window: Option<RangeWindow>,
}

impl<'a> RangeCursor<'a> {
    fn new(series: &'a Series) -> Self {
        Self {
            samples: series.samples(),
            first: 0,
            end: 0,
            previous_window: None,
        }
    }

    /// Select a left-open, right-closed range. Windows may repeat or move
    /// forward; moving either boundary backward is rejected because this
    /// cursor intentionally does not retain history for rewinding.
    pub fn select(&mut self, window: RangeWindow) -> Result<&'a [Sample], CursorError> {
        if window.end_inclusive_ms <= window.start_exclusive_ms {
            return Err(CursorError::InvalidWindow(window));
        }
        if let Some(previous) = self.previous_window {
            if window.start_exclusive_ms < previous.start_exclusive_ms
                || window.end_inclusive_ms < previous.end_inclusive_ms
            {
                return Err(CursorError::WindowMovedBackward {
                    previous,
                    next: window,
                });
            }
        }

        while self.first < self.samples.len()
            && self.samples[self.first].timestamp_ms <= window.start_exclusive_ms
        {
            self.first += 1;
        }
        while self.end < self.samples.len()
            && self.samples[self.end].timestamp_ms <= window.end_inclusive_ms
        {
            self.end += 1;
        }
        self.previous_window = Some(window);
        Ok(&self.samples[self.first..self.end])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CursorError {
    InvalidWindow(RangeWindow),
    WindowMovedBackward {
        previous: RangeWindow,
        next: RangeWindow,
    },
}

impl fmt::Display for CursorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWindow(window) => write!(
                formatter,
                "range window end {} ms must be after start {} ms",
                window.end_inclusive_ms, window.start_exclusive_ms
            ),
            Self::WindowMovedBackward { previous, next } => write!(
                formatter,
                "range cursor cannot move backward from ({}, {}] to ({}, {}]",
                previous.start_exclusive_ms,
                previous.end_inclusive_ms,
                next.start_exclusive_ms,
                next.end_inclusive_ms
            ),
        }
    }
}

impl Error for CursorError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RangeWindow {
    pub start_exclusive_ms: i64,
    pub end_inclusive_ms: i64,
}

impl RangeWindow {
    pub fn new(start_exclusive_ms: i64, end_inclusive_ms: i64) -> Result<Self, ModelError> {
        if end_inclusive_ms <= start_exclusive_ms {
            return Err(ModelError::InvalidRangeWindow {
                start_exclusive_ms,
                end_inclusive_ms,
            });
        }
        Ok(Self {
            start_exclusive_ms,
            end_inclusive_ms,
        })
    }

    /// Construct the Prometheus-style selector `(evaluation-range, evaluation]`.
    pub fn ending_at(evaluation_ms: i64, range_ms: i64) -> Result<Self, ModelError> {
        if range_ms <= 0 {
            return Err(ModelError::NonPositiveRange(range_ms));
        }
        let start_exclusive_ms =
            evaluation_ms
                .checked_sub(range_ms)
                .ok_or(ModelError::TimestampRangeOverflow {
                    evaluation_ms,
                    range_ms,
                })?;
        Self::new(start_exclusive_ms, evaluation_ms)
    }
}

/// Inclusive evaluation start/end with a positive fixed step. The end is
/// evaluated only when it lies on the configured step grid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EvalConfig {
    pub start_ms: i64,
    pub end_ms: i64,
    pub step_ms: i64,
}

impl EvalConfig {
    pub fn new(start_ms: i64, end_ms: i64, step_ms: i64) -> Result<Self, ModelError> {
        if step_ms <= 0 {
            return Err(ModelError::NonPositiveStep(step_ms));
        }
        if end_ms < start_ms {
            return Err(ModelError::EndBeforeStart { start_ms, end_ms });
        }
        Ok(Self {
            start_ms,
            end_ms,
            step_ms,
        })
    }

    pub fn steps(self) -> EvaluationSteps {
        EvaluationSteps {
            next_ms: Some(self.start_ms),
            end_ms: self.end_ms,
            step_ms: self.step_ms,
        }
    }
}

pub struct EvaluationSteps {
    next_ms: Option<i64>,
    end_ms: i64,
    step_ms: i64,
}

impl Iterator for EvaluationSteps {
    type Item = i64;

    fn next(&mut self) -> Option<Self::Item> {
        let current = self.next_ms?;
        if current > self.end_ms {
            self.next_ms = None;
            return None;
        }
        self.next_ms = current.checked_add(self.step_ms);
        Some(current)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelError {
    TimestampsNotStrictlyIncreasing {
        previous_index: usize,
        previous_ms: i64,
        next_index: usize,
        next_ms: i64,
    },
    InvalidRangeWindow {
        start_exclusive_ms: i64,
        end_inclusive_ms: i64,
    },
    NonPositiveRange(i64),
    TimestampRangeOverflow {
        evaluation_ms: i64,
        range_ms: i64,
    },
    NonPositiveStep(i64),
    EndBeforeStart {
        start_ms: i64,
        end_ms: i64,
    },
}

impl fmt::Display for ModelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimestampsNotStrictlyIncreasing {
                previous_index,
                previous_ms,
                next_index,
                next_ms,
            } => write!(
                formatter,
                "sample timestamps must be strictly increasing: sample {previous_index} at {previous_ms} ms is followed by sample {next_index} at {next_ms} ms"
            ),
            Self::InvalidRangeWindow {
                start_exclusive_ms,
                end_inclusive_ms,
            } => write!(
                formatter,
                "range window end {end_inclusive_ms} ms must be after start {start_exclusive_ms} ms"
            ),
            Self::NonPositiveRange(range_ms) => {
                write!(formatter, "range duration must be positive, got {range_ms} ms")
            }
            Self::TimestampRangeOverflow {
                evaluation_ms,
                range_ms,
            } => write!(
                formatter,
                "range start underflows i64 for evaluation {evaluation_ms} ms and duration {range_ms} ms"
            ),
            Self::NonPositiveStep(step_ms) => {
                write!(formatter, "evaluation step must be positive, got {step_ms} ms")
            }
            Self::EndBeforeStart { start_ms, end_ms } => write!(
                formatter,
                "evaluation end {end_ms} ms precedes start {start_ms} ms"
            ),
        }
    }
}

impl Error for ModelError {}

#[cfg(test)]
mod tests {
    use super::{CursorError, EvalConfig, ModelError, RangeWindow, Sample, SampleValue, Series};
    use std::collections::BTreeMap;

    fn sample(timestamp_ms: i64, value: f64) -> Sample {
        Sample {
            timestamp_ms,
            value: SampleValue::Float(value),
        }
    }

    #[test]
    fn validates_order_and_selects_left_open_right_closed_ranges() {
        let series = Series::new(
            BTreeMap::new(),
            vec![sample(0, 0.0), sample(10, 1.0), sample(20, 2.0)],
        )
        .unwrap();
        let selected = series.samples_in(RangeWindow::new(0, 20).unwrap());
        assert_eq!(selected, &[sample(10, 1.0), sample(20, 2.0)]);

        let error =
            Series::new(BTreeMap::new(), vec![sample(10, 1.0), sample(10, 2.0)]).unwrap_err();
        assert!(matches!(
            error,
            ModelError::TimestampsNotStrictlyIncreasing { .. }
        ));
    }

    #[test]
    fn steps_are_inclusive_and_stop_before_off_grid_end() {
        let config = EvalConfig::new(3, 10, 4).unwrap();
        assert_eq!(config.steps().collect::<Vec<_>>(), vec![3, 7]);
        assert_eq!(
            EvalConfig::new(8, 8, 1)
                .unwrap()
                .steps()
                .collect::<Vec<_>>(),
            vec![8]
        );
    }

    #[test]
    fn reusable_cursor_advances_bounded_slices_and_rejects_rewind() {
        let series = Series::new(
            BTreeMap::new(),
            vec![sample(0, 0.0), sample(10, 1.0), sample(20, 2.0)],
        )
        .unwrap();
        let mut cursor = series.cursor();
        assert_eq!(
            cursor.select(RangeWindow::new(-1, 10).unwrap()).unwrap(),
            &[sample(0, 0.0), sample(10, 1.0)]
        );
        assert_eq!(
            cursor.select(RangeWindow::new(0, 20).unwrap()).unwrap(),
            &[sample(10, 1.0), sample(20, 2.0)]
        );
        assert!(matches!(
            cursor.select(RangeWindow::new(-1, 30).unwrap()),
            Err(CursorError::WindowMovedBackward { .. })
        ));
    }
}
