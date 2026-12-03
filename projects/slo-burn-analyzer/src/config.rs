//! Validated service-level objective and replay configuration.

use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt;

const MAX_WINDOW_BUCKETS: u64 = 1_000_000;
pub(crate) const MAX_BUCKETS_PER_ADVANCE: u64 = 100_000;

/// How to handle a rolling window that contains no observed event counts.
///
/// These policies apply only when the entire window is empty. `TreatAsBreach`
/// reports a no-data breach signal without inventing a burn rate or event count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingDataPolicy {
    /// Do not emit a rate or breach for an empty window.
    Skip,
    /// Consider an empty window healthy, with a zero burn rate.
    TreatAsHealthy,
    /// Treat an empty window as a breach caused by missing data; no rate is fabricated.
    TreatAsBreach,
}

/// Action to take when an event arrives after its event-time bucket is final.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LateEventPolicy {
    /// Count and report the event as dropped.
    Drop,
    /// Return an error and reject the event.
    Error,
}

/// Event-count semantics accepted by the streaming input model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSemantics {
    /// `good` and `bad` are disjoint counts; total requests are their sum.
    DisjointGoodBadCounts,
    /// An overlapping good-and-total counter set; unsupported by this input format.
    GoodAndTotalCounts,
}

/// Typed definition of the SLI measured by the event stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliConfig {
    pub event_semantics: EventSemantics,
}

/// Configuration for one SLI's SLO evaluation.
///
/// `target` is the good-event fraction (for example, `0.999` for 99.9%).
/// Event counts are accumulated into fixed `evaluation_interval_ms` buckets;
/// both rolling windows must be an integer multiple of that interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SloConfig {
    /// Stable service or SLI name included in reports.
    pub service: String,
    /// SLI event semantics used to interpret each timestamped count record.
    pub sli: SliConfig,
    /// Required good-event fraction, strictly between zero and one.
    pub target: f64,
    /// Fast rolling window duration in milliseconds.
    pub fast_window_ms: u64,
    /// Slow rolling window duration in milliseconds.
    pub slow_window_ms: u64,
    /// Fixed event-time aggregation and evaluation bucket width in milliseconds.
    pub evaluation_interval_ms: u64,
    /// SLO accounting period used for projected full-budget depletion, in milliseconds.
    pub slo_period_ms: u64,
    /// Minimum fast-window burn rate required for a multi-window breach.
    pub fast_burn_threshold: f64,
    /// Minimum slow-window burn rate required for a multi-window breach.
    pub slow_burn_threshold: f64,
    /// How far behind the maximum observed event time buckets may be finalized.
    /// Zero means events are finalized immediately in timestamp order.
    pub allowed_lateness_ms: u64,
    /// Policy used when a complete rolling window has no observed events.
    pub missing_data_policy: MissingDataPolicy,
    /// Policy applied to events that target an already finalized bucket.
    pub late_event_policy: LateEventPolicy,
}

impl SloConfig {
    /// Validate invariants needed for deterministic event-time evaluation.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.service.trim().is_empty() {
            return Err(ConfigError::new("service must not be empty"));
        }
        match self.sli.event_semantics {
            EventSemantics::DisjointGoodBadCounts => {}
            EventSemantics::GoodAndTotalCounts => {
                return Err(ConfigError::new(
                    "event_semantics must use disjoint good and bad counts",
                ));
            }
        }
        if !self.target.is_finite() || !(0.0..1.0).contains(&self.target) {
            return Err(ConfigError::new(
                "target must be finite and strictly between 0 and 1",
            ));
        }
        if self.evaluation_interval_ms == 0 {
            return Err(ConfigError::new("evaluation_interval_ms must be positive"));
        }
        if self.fast_window_ms == 0 || self.slow_window_ms == 0 {
            return Err(ConfigError::new(
                "fast_window_ms and slow_window_ms must be positive",
            ));
        }
        if self.fast_window_ms >= self.slow_window_ms {
            return Err(ConfigError::new(
                "fast_window_ms must be shorter than slow_window_ms",
            ));
        }
        if !self
            .fast_window_ms
            .is_multiple_of(self.evaluation_interval_ms)
            || !self
                .slow_window_ms
                .is_multiple_of(self.evaluation_interval_ms)
        {
            return Err(ConfigError::new(
                "fast_window_ms and slow_window_ms must be multiples of evaluation_interval_ms",
            ));
        }
        if self.slow_window_ms / self.evaluation_interval_ms > MAX_WINDOW_BUCKETS {
            return Err(ConfigError::new(
                "slow_window_ms must span no more than 1000000 evaluation buckets",
            ));
        }
        if self.slo_period_ms == 0 {
            return Err(ConfigError::new("slo_period_ms must be positive"));
        }
        if !self.fast_burn_threshold.is_finite() || self.fast_burn_threshold <= 0.0 {
            return Err(ConfigError::new(
                "fast_burn_threshold must be finite and positive",
            ));
        }
        if !self.slow_burn_threshold.is_finite() || self.slow_burn_threshold <= 0.0 {
            return Err(ConfigError::new(
                "slow_burn_threshold must be finite and positive",
            ));
        }
        // The evaluator retains unfinalized buckets plus the longest rolling
        // window. Keeping lateness within that horizon avoids unboundedly
        // extending the required retention for a single SLO configuration.
        if self.allowed_lateness_ms > self.slow_window_ms {
            return Err(ConfigError::new(
                "allowed_lateness_ms must not exceed slow_window_ms",
            ));
        }
        let lateness_buckets = self.allowed_lateness_ms / self.evaluation_interval_ms
            + u64::from(
                !self
                    .allowed_lateness_ms
                    .is_multiple_of(self.evaluation_interval_ms),
            );
        if lateness_buckets >= MAX_BUCKETS_PER_ADVANCE {
            return Err(ConfigError::new(
                "allowed_lateness_ms must leave room to flush within 100000 evaluation buckets",
            ));
        }
        Ok(())
    }
}

/// A configuration validation failure with a user-facing explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    message: String,
}

impl ConfigError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for ConfigError {}
