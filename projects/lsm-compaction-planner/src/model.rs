use serde::{Deserialize, Serialize};

const MAX_LEVELS: usize = 12;
const MAX_SIZE_RATIO: u32 = 16;
const MAX_HORIZON_SECONDS: f64 = 365.0 * 24.0 * 60.0 * 60.0;

/// One complete planner input. Capacities are geometric, with level zero sized
/// at `base_level_bytes` and each later level enlarged by `size_ratio`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    pub level_count: usize,
    pub base_level_bytes: u64,
    pub size_ratio: u32,
    /// Fraction of destination bytes rewritten by each leveled compaction,
    /// constrained to the inclusive range [0, 1]. Tiered compactions append runs.
    pub overlap: f64,
    pub workload: Workload,
    pub storage_costs: StorageCosts,
    pub constraints: Constraints,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub ingest_bytes_per_sec: f64,
    pub point_reads_per_sec: f64,
    pub range_reads_per_sec: f64,
    pub horizon_seconds: f64,
    pub tombstone_fraction: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageCosts {
    pub read_cost_per_byte: f64,
    pub write_cost_per_byte: f64,
    pub storage_cost_per_byte_second: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    pub max_write_amp: Option<f64>,
    pub max_read_amp: Option<f64>,
    pub max_space_amp: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Leveled,
    Tiered,
}

impl Scenario {
    /// Reject malformed or unbounded inputs before doing any schedule work.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.chars().any(char::is_control) {
            return Err("scenario name must be non-empty and contain no control characters".into());
        }
        if !(2..=MAX_LEVELS).contains(&self.level_count) {
            return Err(format!("level_count must be between 2 and {MAX_LEVELS}"));
        }
        if self.base_level_bytes == 0 {
            return Err("base_level_bytes must be positive".into());
        }
        if !(2..=MAX_SIZE_RATIO).contains(&self.size_ratio) {
            return Err(format!("size_ratio must be between 2 and {MAX_SIZE_RATIO}"));
        }
        if !self.overlap.is_finite() || !(0.0..=1.0).contains(&self.overlap) {
            return Err("overlap must be finite and between 0 and 1".into());
        }
        for level_index in 0..self.level_count {
            self.level_capacity_bytes(level_index)?;
        }

        let workload = &self.workload;
        validate_nonnegative_finite("ingest_bytes_per_sec", workload.ingest_bytes_per_sec)?;
        validate_nonnegative_finite("point_reads_per_sec", workload.point_reads_per_sec)?;
        validate_nonnegative_finite("range_reads_per_sec", workload.range_reads_per_sec)?;
        if workload.ingest_bytes_per_sec == 0.0
            && workload.point_reads_per_sec == 0.0
            && workload.range_reads_per_sec == 0.0
        {
            return Err("workload must include ingest or reads".into());
        }
        if !workload.horizon_seconds.is_finite()
            || workload.horizon_seconds <= 0.0
            || workload.horizon_seconds > MAX_HORIZON_SECONDS
        {
            return Err("horizon_seconds must be positive and no more than one year".into());
        }
        if !workload.tombstone_fraction.is_finite()
            || !(0.0..=1.0).contains(&workload.tombstone_fraction)
        {
            return Err("tombstone_fraction must be finite and between 0 and 1".into());
        }

        let costs = &self.storage_costs;
        validate_nonnegative_finite("read_cost_per_byte", costs.read_cost_per_byte)?;
        validate_nonnegative_finite("write_cost_per_byte", costs.write_cost_per_byte)?;
        validate_nonnegative_finite(
            "storage_cost_per_byte_second",
            costs.storage_cost_per_byte_second,
        )?;

        validate_optional_limit("max_write_amp", self.constraints.max_write_amp)?;
        validate_optional_limit("max_read_amp", self.constraints.max_read_amp)?;
        validate_optional_limit("max_space_amp", self.constraints.max_space_amp)?;
        Ok(())
    }

    /// Return the maximum modeled bytes at a level, checking both the index and
    /// arithmetic overflow. Level zero is the base level.
    pub fn level_capacity_bytes(&self, level_index: usize) -> Result<u64, String> {
        if level_index >= self.level_count {
            return Err(format!(
                "level index {level_index} is outside the configured level count {}",
                self.level_count
            ));
        }
        let mut capacity = self.base_level_bytes;
        for _ in 0..level_index {
            capacity = capacity
                .checked_mul(u64::from(self.size_ratio))
                .ok_or_else(|| format!("capacity overflow at level {level_index}"))?;
        }
        Ok(capacity)
    }
}

fn validate_nonnegative_finite(field: &str, value: f64) -> Result<(), String> {
    if !value.is_finite() || value < 0.0 {
        return Err(format!("{field} must be finite and non-negative"));
    }
    Ok(())
}

fn validate_optional_limit(field: &str, value: Option<f64>) -> Result<(), String> {
    if let Some(limit) = value {
        if !limit.is_finite() || limit <= 0.0 {
            return Err(format!("{field} must be finite and positive when set"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Constraints, Scenario, StorageCosts, Workload};

    fn scenario() -> Scenario {
        Scenario {
            name: "small".into(),
            level_count: 4,
            base_level_bytes: 1_000,
            size_ratio: 4,
            overlap: 0.5,
            workload: Workload {
                ingest_bytes_per_sec: 100.0,
                point_reads_per_sec: 10.0,
                range_reads_per_sec: 1.0,
                horizon_seconds: 60.0,
                tombstone_fraction: 0.1,
            },
            storage_costs: StorageCosts {
                read_cost_per_byte: 1.0,
                write_cost_per_byte: 1.0,
                storage_cost_per_byte_second: 0.0,
            },
            constraints: Constraints::default(),
        }
    }

    #[test]
    fn capacities_are_geometric_and_checked() {
        let input = scenario();
        assert_eq!(input.level_capacity_bytes(3).unwrap(), 64_000);
        assert!(input.level_capacity_bytes(4).is_err());
        let mut overflowing = input;
        overflowing.base_level_bytes = u64::MAX;
        assert!(overflowing.validate().is_err());
    }

    #[test]
    fn invalid_workload_and_nonfinite_values_are_rejected() {
        let mut input = scenario();
        input.workload.ingest_bytes_per_sec = 0.0;
        input.workload.point_reads_per_sec = 0.0;
        input.workload.range_reads_per_sec = 0.0;
        assert!(input.validate().is_err());

        input.workload.ingest_bytes_per_sec = f64::NAN;
        assert!(input.validate().is_err());
    }
}
