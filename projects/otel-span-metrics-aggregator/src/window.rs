//! Event-time window assignment and watermark management.
//!
//! Windows are aligned to the Unix epoch and use half-open intervals
//! `[start_nanos, end_nanos)`. A manager tracks only windows requested through
//! [`WindowManager::assign`], so idle intervals do not produce empty windows.

use std::collections::BTreeSet;
use std::fmt;

const MAX_WINDOWS_PER_EVENT: u128 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LatePolicy {
    /// Reject spans at or behind the previously established watermark.
    Drop,
    /// Accept late spans while their target windows remain open.
    Update,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowConfig {
    pub size_nanos: u64,
    pub slide_nanos: u64,
    pub allowed_lateness_nanos: u64,
    pub late_policy: LatePolicy,
}

impl WindowConfig {
    pub const fn tumbling(size_nanos: u64, allowed_lateness_nanos: u64) -> Self {
        Self {
            size_nanos,
            slide_nanos: size_nanos,
            allowed_lateness_nanos,
            late_policy: LatePolicy::Drop,
        }
    }

    pub const fn sliding(size_nanos: u64, slide_nanos: u64, allowed_lateness_nanos: u64) -> Self {
        Self {
            size_nanos,
            slide_nanos,
            allowed_lateness_nanos,
            late_policy: LatePolicy::Drop,
        }
    }

    fn validate(self) -> Result<Self, WindowConfigError> {
        if self.size_nanos == 0 {
            return Err(WindowConfigError::ZeroSize);
        }
        if self.slide_nanos == 0 {
            return Err(WindowConfigError::ZeroSlide);
        }

        let fanout = u128::from(self.size_nanos).div_ceil(u128::from(self.slide_nanos));
        if fanout > MAX_WINDOWS_PER_EVENT {
            return Err(WindowConfigError::TooManyOverlappingWindows {
                maximum: MAX_WINDOWS_PER_EVENT as u64,
            });
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowConfigError {
    ZeroSize,
    ZeroSlide,
    TooManyOverlappingWindows { maximum: u64 },
}

impl fmt::Display for WindowConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroSize => formatter.write_str("window size must be non-zero"),
            Self::ZeroSlide => formatter.write_str("window slide must be non-zero"),
            Self::TooManyOverlappingWindows { maximum } => write!(
                formatter,
                "window configuration exceeds the maximum overlap of {maximum}"
            ),
        }
    }
}

impl std::error::Error for WindowConfigError {}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct WindowBounds {
    pub start_nanos: u64,
    /// Exclusive end. `u128` permits a valid window to extend past `u64::MAX`.
    pub end_nanos: u128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WatermarkUpdate {
    pub previous_watermark_nanos: Option<u64>,
    pub watermark_nanos: u64,
    pub late: bool,
    pub accepted: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowError {
    Finished,
}

impl fmt::Display for WindowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Finished => formatter.write_str("window manager has been finished"),
        }
    }
}

impl std::error::Error for WindowError {}

/// Assigns event timestamps to windows and finalizes pending windows by watermark.
///
/// The watermark is `max_event_time - allowed_lateness`, clamped at zero. A
/// timestamp is late when it is less than the watermark that was
/// established before that timestamp was observed. This avoids classifying the
/// event that advances the watermark as late itself.
pub struct WindowManager {
    config: WindowConfig,
    max_event_time_nanos: Option<u64>,
    watermark_nanos: Option<u64>,
    pending: BTreeSet<WindowBounds>,
    finished: bool,
}

impl WindowManager {
    pub fn new(config: WindowConfig) -> Result<Self, WindowConfigError> {
        Ok(Self {
            config: config.validate()?,
            max_event_time_nanos: None,
            watermark_nanos: None,
            pending: BTreeSet::new(),
            finished: false,
        })
    }

    pub fn observe(&mut self, event_time_nanos: u64) -> Result<WatermarkUpdate, WindowError> {
        if self.finished {
            return Err(WindowError::Finished);
        }

        let previous_watermark_nanos = self.watermark_nanos;
        let late = previous_watermark_nanos.is_some_and(|watermark| event_time_nanos < watermark);
        let accepted = !late || self.config.late_policy == LatePolicy::Update;

        self.max_event_time_nanos = Some(
            self.max_event_time_nanos
                .map_or(event_time_nanos, |maximum| maximum.max(event_time_nanos)),
        );
        let next_watermark = self
            .max_event_time_nanos
            .expect("max event time was set above")
            .saturating_sub(self.config.allowed_lateness_nanos);
        self.watermark_nanos = Some(
            self.watermark_nanos
                .map_or(next_watermark, |watermark| watermark.max(next_watermark)),
        );

        Ok(WatermarkUpdate {
            previous_watermark_nanos,
            watermark_nanos: self.watermark_nanos.expect("watermark was set above"),
            late,
            accepted,
        })
    }

    /// Returns every still-open window containing this timestamp and records
    /// those windows for later finalization. The caller should first consult
    /// [`WatermarkUpdate::accepted`] when applying the configured late policy.
    pub fn assign(&mut self, event_time_nanos: u64) -> Vec<WindowBounds> {
        if self.finished {
            return Vec::new();
        }

        let timestamp = u128::from(event_time_nanos);
        let size = u128::from(self.config.size_nanos);
        let slide = u128::from(self.config.slide_nanos);
        let first_candidate = timestamp.saturating_sub(size - 1).div_ceil(slide);
        let last_candidate = timestamp / slide;
        let mut assigned = Vec::new();

        for index in first_candidate..=last_candidate {
            let start = index * slide;
            let end = start + size;
            if start > timestamp || end <= timestamp {
                continue;
            }

            let bounds = WindowBounds {
                start_nanos: start as u64,
                end_nanos: end,
            };
            if self
                .watermark_nanos
                .is_some_and(|watermark| end <= u128::from(watermark))
            {
                continue;
            }

            self.pending.insert(bounds);
            assigned.push(bounds);
        }

        assigned
    }

    pub fn watermark_nanos(&self) -> Option<u64> {
        self.watermark_nanos
    }

    /// Finalizes pending windows whose exclusive end is at or behind watermark.
    pub fn finalize_ready(&mut self) -> Vec<WindowBounds> {
        let Some(watermark) = self.watermark_nanos else {
            return Vec::new();
        };

        let watermark = u128::from(watermark);
        let ready: Vec<_> = self
            .pending
            .iter()
            .copied()
            .take_while(|window| window.end_nanos <= watermark)
            .collect();
        for window in &ready {
            self.pending.remove(window);
        }
        ready
    }

    /// Finalizes all remaining non-empty windows in deterministic order.
    pub fn finish(&mut self) -> Vec<WindowBounds> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        std::mem::take(&mut self.pending).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{LatePolicy, WindowBounds, WindowConfig, WindowManager};

    #[test]
    fn watermark_finalizes_tumbling_windows_and_drops_late_events() {
        let mut manager = WindowManager::new(WindowConfig {
            late_policy: LatePolicy::Drop,
            ..WindowConfig::tumbling(10, 5)
        })
        .expect("valid window configuration");

        let first = manager.observe(3).expect("manager is open");
        assert!(!first.late);
        assert!(first.accepted);
        assert_eq!(
            manager.assign(3),
            vec![WindowBounds {
                start_nanos: 0,
                end_nanos: 10
            }]
        );

        let advanced = manager.observe(20).expect("manager is open");
        assert_eq!(advanced.watermark_nanos, 15);
        assert_eq!(
            manager.finalize_ready(),
            vec![WindowBounds {
                start_nanos: 0,
                end_nanos: 10
            }]
        );

        let late = manager.observe(2).expect("manager is open");
        assert!(late.late);
        assert!(!late.accepted);
        assert!(manager.assign(2).is_empty());
    }

    #[test]
    fn sliding_windows_are_sorted_and_update_policy_cannot_reopen_finalized_windows() {
        let mut manager = WindowManager::new(WindowConfig {
            late_policy: LatePolicy::Update,
            ..WindowConfig::sliding(10, 5, 5)
        })
        .expect("valid window configuration");

        manager.observe(20).expect("manager is open");
        assert_eq!(
            manager.assign(16),
            vec![
                WindowBounds {
                    start_nanos: 10,
                    end_nanos: 20
                },
                WindowBounds {
                    start_nanos: 15,
                    end_nanos: 25
                },
            ]
        );

        let late = manager.observe(14).expect("manager is open");
        assert!(late.late);
        assert!(late.accepted);
        assert_eq!(
            manager.assign(14),
            vec![WindowBounds {
                start_nanos: 10,
                end_nanos: 20
            }]
        );
    }
}
