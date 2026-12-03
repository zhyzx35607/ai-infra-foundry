//! Event-time bucket aggregation and rolling multi-window burn evaluation.

use crate::config::MAX_BUCKETS_PER_ADVANCE;
use crate::{LateEventPolicy, MissingDataPolicy, SloConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::error::Error;
use std::fmt;

/// A count delta timestamped in milliseconds since the Unix epoch.
///
/// Counts are assigned to the fixed evaluation bucket containing `timestamp_ms`.
/// The event total is always `good + bad`; callers cannot provide an inconsistent
/// denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub timestamp_ms: u64,
    pub good: u64,
    pub bad: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    good: u64,
    bad: u64,
}

impl Counts {
    fn add(&mut self, other: Self) -> Result<(), AnalyzerError> {
        let good = self
            .good
            .checked_add(other.good)
            .ok_or(AnalyzerError::CountOverflow)?;
        let bad = self
            .bad
            .checked_add(other.bad)
            .ok_or(AnalyzerError::CountOverflow)?;
        self.good = good;
        self.bad = bad;
        Ok(())
    }

    fn subtract(&mut self, other: Self) {
        // The rolling total is the exact sum of its queue, so underflow would
        // indicate an internal invariant violation rather than input failure.
        self.good -= other.good;
        self.bad -= other.bad;
    }

    fn total(self) -> Result<u64, AnalyzerError> {
        self.good
            .checked_add(self.bad)
            .ok_or(AnalyzerError::CountOverflow)
    }
}

struct RollingWindow {
    width_buckets: u64,
    buckets: VecDeque<(u64, Counts)>,
    totals: Counts,
}

impl RollingWindow {
    fn new(width_buckets: u64) -> Self {
        Self {
            width_buckets,
            buckets: VecDeque::new(),
            totals: Counts::default(),
        }
    }

    fn projected_totals(&self, index: u64, counts: Counts) -> Result<Counts, AnalyzerError> {
        let earliest = index.saturating_sub(self.width_buckets - 1);
        let mut totals = self.totals;
        for (bucket_index, removed) in &self.buckets {
            if *bucket_index >= earliest {
                break;
            }
            totals.subtract(*removed);
        }
        totals.add(counts)?;
        totals.total()?;
        Ok(totals)
    }

    fn push(&mut self, index: u64, counts: Counts, totals: Counts) {
        let earliest = index.saturating_sub(self.width_buckets - 1);
        while self
            .buckets
            .front()
            .is_some_and(|(bucket_index, _)| *bucket_index < earliest)
        {
            self.buckets.pop_front();
        }
        self.buckets.push_back((index, counts));
        self.totals = totals;
    }
}

/// One evaluated rolling-window pair at an event-time bucket boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    pub service: String,
    /// End timestamp of the bucket just evaluated.
    pub timestamp_ms: u64,
    pub fast_good: u64,
    pub fast_bad: u64,
    pub fast_error_ratio: Option<f64>,
    /// Observed errors divided by the SLO's allowed error fraction.
    pub fast_burn_rate: Option<f64>,
    pub slow_good: u64,
    pub slow_bad: u64,
    pub slow_error_ratio: Option<f64>,
    pub slow_burn_rate: Option<f64>,
    pub fast_breach: bool,
    pub slow_breach: bool,
    /// Both the fast and slow conditions must hold for a multi-window breach.
    pub breach: bool,
    /// Estimated time to consume a fresh full budget at the current slow rate.
    pub projected_full_budget_depletion_ms: Option<u64>,
}

/// The reason a multi-window breach was attributed to a rate or data gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreachCause {
    FastBurnRate,
    SlowBurnRate,
    FastWindowNoData,
    SlowWindowNoData,
}

/// A maximal contiguous interval during which both burn conditions held.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BreachInterval {
    pub service: String,
    /// Inclusive timestamp of the first violating evaluation.
    pub start_ms: u64,
    /// Exclusive timestamp of recovery, or one evaluation interval after the
    /// final violating evaluation when replay ends during an active breach.
    pub end_ms: u64,
    pub fast_window_ms: u64,
    pub slow_window_ms: u64,
    pub fast_burn_threshold: f64,
    pub slow_burn_threshold: f64,
    pub peak_fast_burn_rate: Option<f64>,
    pub peak_slow_burn_rate: Option<f64>,
    /// Minimum projected depletion horizon observed during the interval.
    pub projected_full_budget_depletion_ms: Option<u64>,
    pub evaluation_count: u64,
    pub causes: Vec<BreachCause>,
}

struct OpenInterval {
    start_ms: u64,
    last_breach_ms: u64,
    peak_fast_burn_rate: Option<f64>,
    peak_slow_burn_rate: Option<f64>,
    projected_full_budget_depletion_ms: Option<u64>,
    evaluation_count: u64,
    causes: Vec<BreachCause>,
}

impl OpenInterval {
    fn include(
        &mut self,
        evaluation: &Evaluation,
        causes: &[BreachCause],
    ) -> Result<(), AnalyzerError> {
        self.last_breach_ms = evaluation.timestamp_ms;
        self.peak_fast_burn_rate = max_option(self.peak_fast_burn_rate, evaluation.fast_burn_rate);
        self.peak_slow_burn_rate = max_option(self.peak_slow_burn_rate, evaluation.slow_burn_rate);
        self.projected_full_budget_depletion_ms = min_option(
            self.projected_full_budget_depletion_ms,
            evaluation.projected_full_budget_depletion_ms,
        );
        self.evaluation_count = self
            .evaluation_count
            .checked_add(1)
            .ok_or(AnalyzerError::CountOverflow)?;
        for cause in causes {
            if !self.causes.contains(cause) {
                self.causes.push(*cause);
            }
        }
        self.causes.sort_unstable();
        Ok(())
    }
}

fn max_option(left: Option<f64>, right: Option<f64>) -> Option<f64> {
    match (left, right) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

fn min_option(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

fn threshold_reached(rate: f64, threshold: f64) -> bool {
    let tolerance = rate.abs().max(threshold.abs()).max(1.0) * f64::EPSILON * 8.0;
    rate >= threshold || threshold - rate <= tolerance
}

/// New evaluations, completed intervals, and input diagnostics from one step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Update {
    pub evaluations: Vec<Evaluation>,
    pub intervals: Vec<BreachInterval>,
    /// Timestamps of events discarded by the configured late-event policy.
    pub dropped_late_events: Vec<u64>,
}

/// Incremental event-time SLO evaluator with bounded rolling state.
pub struct Analyzer {
    config: SloConfig,
    fast: RollingWindow,
    slow: RollingWindow,
    pending: BTreeMap<u64, Counts>,
    first_bucket: Option<u64>,
    next_bucket: Option<u64>,
    max_seen_bucket: Option<u64>,
    max_seen_timestamp: Option<u64>,
    open_interval: Option<OpenInterval>,
    finished: bool,
}

impl Analyzer {
    /// Create an evaluator after validating all configuration invariants.
    pub fn new(config: SloConfig) -> Result<Self, AnalyzerError> {
        config.validate()?;
        let interval = config.evaluation_interval_ms;
        Ok(Self {
            fast: RollingWindow::new(config.fast_window_ms / interval),
            slow: RollingWindow::new(config.slow_window_ms / interval),
            config,
            pending: BTreeMap::new(),
            first_bucket: None,
            next_bucket: None,
            max_seen_bucket: None,
            max_seen_timestamp: None,
            open_interval: None,
            finished: false,
        })
    }

    /// Add one event, finalizing every bucket behind the event-time watermark.
    pub fn push(&mut self, event: Event) -> Result<Update, AnalyzerError> {
        if self.finished {
            return Err(AnalyzerError::AlreadyFinished);
        }
        let bucket = event.timestamp_ms / self.config.evaluation_interval_ms;
        let mut rewind_start = None;
        if self.next_bucket.is_some_and(|next| bucket < next) {
            let can_extend_unprocessed_start = self.next_bucket == self.first_bucket
                && self.max_seen_timestamp.is_some_and(|seen| {
                    bucket
                        >= seen.saturating_sub(self.config.allowed_lateness_ms)
                            / self.config.evaluation_interval_ms
                });
            if can_extend_unprocessed_start {
                rewind_start = Some(bucket);
            } else {
                return match self.config.late_event_policy {
                    LateEventPolicy::Drop => Ok(Update {
                        dropped_late_events: vec![event.timestamp_ms],
                        ..Update::default()
                    }),
                    LateEventPolicy::Error => Err(AnalyzerError::LateEvent {
                        timestamp_ms: event.timestamp_ms,
                    }),
                };
            }
        }

        let counts = Counts {
            good: event.good,
            bad: event.bad,
        };
        counts.total()?;

        let max_seen_timestamp = self
            .max_seen_timestamp
            .map_or(event.timestamp_ms, |seen| seen.max(event.timestamp_ms));
        let watermark = max_seen_timestamp.saturating_sub(self.config.allowed_lateness_ms);
        let complete_exclusive = watermark / self.config.evaluation_interval_ms;
        let advance_start = rewind_start.or(self.next_bucket);
        if let Some(start) = advance_start {
            Self::check_advance_distance(start, complete_exclusive)?;
        }

        if let Some(start) = rewind_start {
            self.first_bucket = Some(start);
            self.next_bucket = Some(start);
        }
        self.pending.entry(bucket).or_default().add(counts)?;
        self.first_bucket.get_or_insert(bucket);
        self.next_bucket.get_or_insert(bucket);
        self.max_seen_bucket = Some(self.max_seen_bucket.map_or(bucket, |seen| seen.max(bucket)));
        self.max_seen_timestamp = Some(max_seen_timestamp);
        self.advance_to(complete_exclusive)
    }

    /// Flush all buckets through the last observed bucket and close any active interval.
    pub fn finish(&mut self) -> Result<Update, AnalyzerError> {
        if self.finished {
            return Err(AnalyzerError::AlreadyFinished);
        }
        self.finished = true;
        let Some(last_bucket) = self.max_seen_bucket else {
            return Ok(Update::default());
        };
        let complete_exclusive = last_bucket
            .checked_add(1)
            .ok_or(AnalyzerError::TimestampOverflow)?;
        let mut update = self.advance_to(complete_exclusive)?;
        if let Some(open) = self.open_interval.take() {
            let end_ms = open
                .last_breach_ms
                .checked_add(self.config.evaluation_interval_ms)
                .ok_or(AnalyzerError::TimestampOverflow)?;
            update.intervals.push(self.close_interval(open, end_ms));
        }
        Ok(update)
    }

    fn advance_to(&mut self, complete_exclusive: u64) -> Result<Update, AnalyzerError> {
        let mut update = Update::default();
        if let Some(start) = self.next_bucket {
            Self::check_advance_distance(start, complete_exclusive)?;
        }
        while let Some(index) = self.next_bucket {
            if index >= complete_exclusive {
                break;
            }
            let counts = self.pending.remove(&index).unwrap_or_default();
            let fast_totals = self.fast.projected_totals(index, counts)?;
            let slow_totals = self.slow.projected_totals(index, counts)?;
            self.fast.push(index, counts, fast_totals);
            self.slow.push(index, counts, slow_totals);
            if let Some(first) = self.first_bucket {
                let buckets_seen = index - first + 1;
                let slow_width = self.config.slow_window_ms / self.config.evaluation_interval_ms;
                if buckets_seen >= slow_width {
                    let timestamp_ms = index
                        .checked_add(1)
                        .and_then(|boundary| {
                            boundary.checked_mul(self.config.evaluation_interval_ms)
                        })
                        .ok_or(AnalyzerError::TimestampOverflow)?;
                    let evaluation = self.evaluate(timestamp_ms)?;
                    self.record_evaluation(&evaluation, &mut update.intervals)?;
                    update.evaluations.push(evaluation);
                }
            }
            self.next_bucket = Some(
                index
                    .checked_add(1)
                    .ok_or(AnalyzerError::TimestampOverflow)?,
            );
        }
        Ok(update)
    }

    fn check_advance_distance(start: u64, complete_exclusive: u64) -> Result<(), AnalyzerError> {
        let requested_buckets = complete_exclusive.saturating_sub(start);
        if requested_buckets > MAX_BUCKETS_PER_ADVANCE {
            return Err(AnalyzerError::CatchUpLimitExceeded {
                requested_buckets,
                limit: MAX_BUCKETS_PER_ADVANCE,
            });
        }
        Ok(())
    }

    fn evaluate(&self, timestamp_ms: u64) -> Result<Evaluation, AnalyzerError> {
        let fast_total = self.fast.totals.total()?;
        let slow_total = self.slow.totals.total()?;
        let error_budget = 1.0 - self.config.target;
        let (fast_error_ratio, fast_burn_rate, fast_breach) = self.window_rate(
            self.fast.totals,
            fast_total,
            self.config.fast_burn_threshold,
            error_budget,
        );
        let (slow_error_ratio, slow_burn_rate, slow_breach) = self.window_rate(
            self.slow.totals,
            slow_total,
            self.config.slow_burn_threshold,
            error_budget,
        );
        let projected_full_budget_depletion_ms =
            slow_burn_rate.filter(|rate| *rate > 0.0).map(|rate| {
                let estimate = self.config.slo_period_ms as f64 / rate;
                if estimate >= u64::MAX as f64 {
                    u64::MAX
                } else {
                    let nearest = estimate.round();
                    let tolerance = estimate.abs().max(1.0) * f64::EPSILON * 16.0;
                    if (estimate - nearest).abs() <= tolerance {
                        nearest.max(1.0) as u64
                    } else {
                        estimate.ceil() as u64
                    }
                }
            });
        Ok(Evaluation {
            service: self.config.service.clone(),
            timestamp_ms,
            fast_good: self.fast.totals.good,
            fast_bad: self.fast.totals.bad,
            fast_error_ratio,
            fast_burn_rate,
            slow_good: self.slow.totals.good,
            slow_bad: self.slow.totals.bad,
            slow_error_ratio,
            slow_burn_rate,
            fast_breach,
            slow_breach,
            breach: fast_breach && slow_breach,
            projected_full_budget_depletion_ms,
        })
    }

    fn window_rate(
        &self,
        counts: Counts,
        total: u64,
        threshold: f64,
        error_budget: f64,
    ) -> (Option<f64>, Option<f64>, bool) {
        if total == 0 {
            return match self.config.missing_data_policy {
                MissingDataPolicy::Skip => (None, None, false),
                MissingDataPolicy::TreatAsHealthy => (Some(0.0), Some(0.0), false),
                MissingDataPolicy::TreatAsBreach => (None, None, true),
            };
        }
        let ratio = counts.bad as f64 / total as f64;
        let burn = ratio / error_budget;
        (Some(ratio), Some(burn), threshold_reached(burn, threshold))
    }

    fn record_evaluation(
        &mut self,
        evaluation: &Evaluation,
        completed: &mut Vec<BreachInterval>,
    ) -> Result<(), AnalyzerError> {
        if evaluation.breach {
            let causes = self.causes(evaluation);
            match &mut self.open_interval {
                Some(open) => open.include(evaluation, &causes)?,
                None => {
                    let mut open = OpenInterval {
                        start_ms: evaluation.timestamp_ms,
                        last_breach_ms: evaluation.timestamp_ms,
                        peak_fast_burn_rate: None,
                        peak_slow_burn_rate: None,
                        projected_full_budget_depletion_ms: None,
                        evaluation_count: 0,
                        causes: Vec::new(),
                    };
                    open.include(evaluation, &causes)?;
                    self.open_interval = Some(open);
                }
            }
        } else if let Some(open) = self.open_interval.take() {
            completed.push(self.close_interval(open, evaluation.timestamp_ms));
        }
        Ok(())
    }

    fn causes(&self, evaluation: &Evaluation) -> Vec<BreachCause> {
        let mut causes = Vec::with_capacity(4);
        if evaluation
            .fast_burn_rate
            .is_some_and(|rate| threshold_reached(rate, self.config.fast_burn_threshold))
        {
            causes.push(BreachCause::FastBurnRate);
        } else if evaluation.fast_burn_rate.is_none()
            && self.config.missing_data_policy == MissingDataPolicy::TreatAsBreach
        {
            causes.push(BreachCause::FastWindowNoData);
        }
        if evaluation
            .slow_burn_rate
            .is_some_and(|rate| threshold_reached(rate, self.config.slow_burn_threshold))
        {
            causes.push(BreachCause::SlowBurnRate);
        } else if evaluation.slow_burn_rate.is_none()
            && self.config.missing_data_policy == MissingDataPolicy::TreatAsBreach
        {
            causes.push(BreachCause::SlowWindowNoData);
        }
        causes
    }

    fn close_interval(&self, open: OpenInterval, end_ms: u64) -> BreachInterval {
        BreachInterval {
            service: self.config.service.clone(),
            start_ms: open.start_ms,
            end_ms,
            fast_window_ms: self.config.fast_window_ms,
            slow_window_ms: self.config.slow_window_ms,
            fast_burn_threshold: self.config.fast_burn_threshold,
            slow_burn_threshold: self.config.slow_burn_threshold,
            peak_fast_burn_rate: open.peak_fast_burn_rate,
            peak_slow_burn_rate: open.peak_slow_burn_rate,
            projected_full_budget_depletion_ms: open.projected_full_budget_depletion_ms,
            evaluation_count: open.evaluation_count,
            causes: open.causes,
        }
    }
}

/// Errors produced by config validation, event replay, or arithmetic limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalyzerError {
    Config(crate::ConfigError),
    LateEvent { timestamp_ms: u64 },
    AlreadyFinished,
    CountOverflow,
    TimestampOverflow,
    CatchUpLimitExceeded { requested_buckets: u64, limit: u64 },
}

impl fmt::Display for AnalyzerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(error) => write!(formatter, "invalid SLO configuration: {error}"),
            Self::LateEvent { timestamp_ms } => {
                write!(
                    formatter,
                    "event at {timestamp_ms} ms is later than the watermark"
                )
            }
            Self::AlreadyFinished => formatter.write_str("analyzer has already been finished"),
            Self::CountOverflow => {
                formatter.write_str("event count exceeds the supported u64 range")
            }
            Self::TimestampOverflow => {
                formatter.write_str("event-time timestamp exceeds the supported u64 range")
            }
            Self::CatchUpLimitExceeded {
                requested_buckets,
                limit,
            } => write!(
                formatter,
                "event-time jump requires {requested_buckets} buckets in one update; limit is {limit}"
            ),
        }
    }
}

impl Error for AnalyzerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Config(error) => Some(error),
            _ => None,
        }
    }
}

impl From<crate::ConfigError> for AnalyzerError {
    fn from(error: crate::ConfigError) -> Self {
        Self::Config(error)
    }
}
