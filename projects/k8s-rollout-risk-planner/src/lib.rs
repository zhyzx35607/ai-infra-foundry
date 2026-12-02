use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct RolloutConfig {
    pub replicas: u32,
    pub max_surge: u32,
    pub max_unavailable: u32,
    pub readiness_seconds: u64,
    pub termination_grace_seconds: u64,
    /// Optional scheduler capacity for all old and new pods.
    pub capacity: Option<u32>,
}

impl Default for RolloutConfig {
    fn default() -> Self {
        Self {
            replicas: 3,
            max_surge: 1,
            max_unavailable: 0,
            readiness_seconds: 10,
            termination_grace_seconds: 30,
            capacity: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub field: String,
    pub message: String,
}

impl RolloutConfig {
    pub fn validate(&self) -> Result<(), Vec<Diagnostic>> {
        let mut errors = Vec::new();
        if self.replicas == 0 {
            errors.push(Diagnostic {
                field: "replicas".into(),
                message: "must be greater than zero".into(),
            });
        }
        if self.max_surge == 0 && self.max_unavailable == 0 {
            errors.push(Diagnostic {
                field: "strategy".into(),
                message: "max_surge and max_unavailable cannot both be zero".into(),
            });
        }
        if self.max_unavailable > self.replicas {
            errors.push(Diagnostic {
                field: "max_unavailable".into(),
                message: "cannot exceed replicas".into(),
            });
        }
        if self.capacity.is_some_and(|c| c < self.replicas) {
            errors.push(Diagnostic {
                field: "capacity".into(),
                message: "must fit at least the desired replicas".into(),
            });
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Step {
    pub time_seconds: u64,
    pub event: String,
    pub ready_replicas: u32,
    pub total_replicas: u32,
    pub available_replicas: u32,
    pub unavailable_replicas: u32,
    pub bottleneck: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub desired_replicas: u32,
    pub minimum_available: u32,
    pub peak_replicas: u32,
    pub duration_seconds: u64,
    pub steps: Vec<Step>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Ready,
    Terminate,
}

/// Discrete-event model. Replacements become ready after readiness delay; old pods
/// terminate only after replacements are ready and their grace period elapses.
pub fn simulate(config: &RolloutConfig) -> Result<Report, Vec<Diagnostic>> {
    config.validate()?;
    let n = config.replicas;
    let mut old = n;
    let mut new_pending = 0u32;
    let mut new_ready = 0u32;
    let mut old_terminating = 0u32;
    let mut events: BinaryHeap<Reverse<(u64, u8, u32, Kind)>> = BinaryHeap::new();
    let mut steps = Vec::new();
    let mut now = 0u64;
    let mut peak = n;
    let mut min_available = n;
    let mut next_id = 0;
    let surge = config.max_surge;
    let capacity = config.capacity.unwrap_or(u32::MAX);
    let max_unavailable = config.max_unavailable;
    let mut iteration_guard = 0u64;

    loop {
        iteration_guard += 1;
        if iteration_guard > u64::from(n).saturating_mul(20).saturating_add(100) {
            break;
        }
        let desired_left = n.saturating_sub(new_ready + new_pending + old_terminating);
        let total = old + new_pending + new_ready + old_terminating;
        // Start replacements while under surge and scheduler capacity. If blocked,
        // free slots only by taking old pods down within the unavailable budget.
        let room_surge = n.saturating_add(surge).saturating_sub(total);
        let room_capacity = capacity.saturating_sub(total);
        let launch = desired_left.min(room_surge).min(room_capacity);
        for _ in 0..launch {
            new_pending += 1;
            next_id += 1;
            events.push(Reverse((
                now.saturating_add(config.readiness_seconds),
                0,
                next_id,
                Kind::Ready,
            )));
        }
        if launch > 0 {
            peak = peak.max(old + new_pending + new_ready + old_terminating);
        }
        if new_ready == n && old == 0 && old_terminating == 0 && new_pending == 0 {
            break;
        }

        let availability_floor = n.saturating_sub(max_unavailable);
        let safe_old = old.saturating_sub(availability_floor.saturating_sub(new_ready));
        let terminate_now = old.min(safe_old);
        if terminate_now > 0 {
            old -= terminate_now;
            old_terminating += terminate_now;
            for _ in 0..terminate_now {
                next_id += 1;
                events.push(Reverse((
                    now.saturating_add(config.termination_grace_seconds),
                    1,
                    next_id,
                    Kind::Terminate,
                )));
            }
        }
        if let Some(Reverse((at, _, _, _))) = events.peek().copied() {
            now = at;
            // Apply all events at this timestamp, readiness before termination.
            while let Some(Reverse((at2, _, _, kind))) = events.peek().copied() {
                if at2 != now {
                    break;
                }
                events.pop();
                match kind {
                    Kind::Ready => {
                        new_pending = new_pending.saturating_sub(1);
                        new_ready += 1;
                    }
                    Kind::Terminate => {
                        old_terminating = old_terminating.saturating_sub(1);
                    }
                }
            }
            let total = old + new_pending + new_ready + old_terminating;
            let available = old + new_ready;
            min_available = min_available.min(available);
            let bottleneck = if config.capacity.is_some() && total >= capacity && new_ready < n {
                "capacity"
            } else if new_pending > 0 {
                "readiness"
            } else if old_terminating > 0 {
                "termination_grace"
            } else if new_ready < n {
                "surge_or_unavailable_budget"
            } else {
                "none"
            };
            steps.push(Step {
                time_seconds: now,
                event: "readiness_or_termination".into(),
                ready_replicas: new_ready,
                total_replicas: total,
                available_replicas: available,
                unavailable_replicas: n.saturating_sub(available),
                bottleneck: bottleneck.into(),
            });
        } else {
            break;
        }
    }
    Ok(Report {
        desired_replicas: n,
        minimum_available: min_available,
        peak_replicas: peak,
        duration_seconds: now,
        steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scenarios_respect_replica_and_availability_bounds() {
        for (surge, unavailable, capacity) in [(1, 0, None), (2, 0, None), (2, 1, Some(3))] {
            let cfg = RolloutConfig {
                replicas: 3,
                max_surge: surge,
                max_unavailable: unavailable,
                readiness_seconds: 2,
                termination_grace_seconds: 1,
                capacity,
            };
            let report = simulate(&cfg).unwrap();
            assert!(report.peak_replicas <= capacity.unwrap_or(5));
            assert!(report.minimum_available >= 3 - unavailable);
            assert_eq!(report.steps.last().unwrap().ready_replicas, 3);
        }
    }
    #[test]
    fn invalid_strategy_has_field_diagnostic() {
        let cfg = RolloutConfig {
            max_surge: 0,
            max_unavailable: 0,
            ..RolloutConfig::default()
        };
        assert_eq!(cfg.validate().unwrap_err()[0].field, "strategy");
    }
}
