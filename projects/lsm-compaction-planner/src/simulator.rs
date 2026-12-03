use crate::model::{Policy, Scenario};
use serde::Serialize;

/// Upper bound on the combined flush and compaction events in one plan.
/// Keeping this limit independent of the input size prevents a valid-looking
/// JSON document from requesting an unbounded schedule simulation.
const MAX_SIMULATION_EVENTS: u64 = 100_000;

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub policy: Policy,
    pub metrics: PlanMetrics,
    pub levels: Vec<LevelMetrics>,
    pub compaction_events: u64,
    pub compaction_read_bytes: f64,
    pub compaction_write_bytes: f64,
    pub bottleneck: String,
    pub feasible: bool,
    pub infeasibility_reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlanMetrics {
    pub ingest_bytes: f64,
    pub physical_write_bytes: f64,
    pub compaction_read_bytes: f64,
    pub compaction_write_bytes: f64,
    /// Physical bytes written, including the initial flush, divided by bytes
    /// ingested during the modeled horizon.
    pub write_amplification: f64,
    /// Number of candidate runs searched by an average point lookup.
    pub read_amplification: f64,
    /// Bytes retained, including unreclaimed tombstones, divided by the ideal
    /// live data size after tombstone removal.
    pub space_amplification: f64,
    pub read_cost: f64,
    pub write_cost: f64,
    pub storage_cost: f64,
    pub total_cost: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LevelMetrics {
    pub level: usize,
    pub capacity_bytes: u64,
    pub stored_bytes: f64,
    pub tombstone_bytes: f64,
    pub runs: usize,
    /// Contribution to aggregate point-read amplification.
    pub read_amplification: f64,
    /// Writes attributed to this level divided by total ingested bytes.
    pub write_amplification: f64,
    /// This level's retained bytes divided by ideal live data across the LSM.
    pub space_amplification: f64,
    pub compaction_events: u64,
    pub compaction_read_bytes: f64,
    pub compaction_write_bytes: f64,
    pub flush_write_bytes: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Run {
    bytes: f64,
    tombstone_bytes: f64,
}

#[derive(Clone, Debug, Default)]
struct LevelState {
    runs: Vec<Run>,
    compaction_events: u64,
    compaction_read_bytes: f64,
    compaction_write_bytes: f64,
    flush_write_bytes: f64,
}

impl LevelState {
    fn bytes(&self) -> f64 {
        self.runs.iter().map(|run| run.bytes).sum()
    }

    fn tombstones(&self) -> f64 {
        self.runs.iter().map(|run| run.tombstone_bytes).sum()
    }
}

struct Scheduler<'a> {
    scenario: &'a Scenario,
    policy: Policy,
    levels: Vec<LevelState>,
    events: u64,
    compaction_events: u64,
    compaction_read_bytes: f64,
    compaction_write_bytes: f64,
}

impl<'a> Scheduler<'a> {
    fn new(scenario: &'a Scenario, policy: Policy) -> Self {
        Self {
            scenario,
            policy,
            levels: vec![LevelState::default(); scenario.level_count],
            events: 0,
            compaction_events: 0,
            compaction_read_bytes: 0.0,
            compaction_write_bytes: 0.0,
        }
    }

    fn record_event(&mut self) -> Result<(), String> {
        self.events = self
            .events
            .checked_add(1)
            .ok_or_else(|| "simulation event counter overflow".to_string())?;
        if self.events > MAX_SIMULATION_EVENTS {
            return Err(format!(
                "schedule exceeds the {MAX_SIMULATION_EVENTS} event simulation bound"
            ));
        }
        Ok(())
    }

    fn flush(&mut self, bytes: f64) -> Result<(), String> {
        self.record_event()?;
        let tombstones = bytes * self.scenario.workload.tombstone_fraction;
        self.levels[0].flush_write_bytes += bytes;
        self.levels[0].runs.push(Run {
            bytes,
            tombstone_bytes: tombstones,
        });
        self.maybe_compact(0)
    }

    fn maybe_compact(&mut self, level: usize) -> Result<(), String> {
        if level + 1 >= self.levels.len() {
            return Ok(());
        }
        let state = &self.levels[level];
        let should_compact = match self.policy {
            // A leveled destination is represented as one non-overlapping run.
            // Every additional run triggers a merge before it can accumulate.
            Policy::Leveled => {
                state.runs.len() > 1
                    || state.bytes() > self.scenario.level_capacity_bytes(level)? as f64
            }
            // Tiered levels retain up to T runs and merge them together.
            Policy::Tiered => {
                let tier_capacity = self.scenario.level_capacity_bytes(level + 1)? as f64;
                state.runs.len() >= self.scenario.size_ratio as usize
                    || state.bytes() > tier_capacity
            }
        };
        if should_compact {
            self.compact(level)?;
        }
        Ok(())
    }

    fn compact(&mut self, level: usize) -> Result<(), String> {
        self.record_event()?;
        let destination = level + 1;
        let source_runs = std::mem::take(&mut self.levels[level].runs);
        if source_runs.is_empty() {
            return Ok(());
        }

        let source_bytes: f64 = source_runs.iter().map(|run| run.bytes).sum();
        let source_tombstones: f64 = source_runs.iter().map(|run| run.tombstone_bytes).sum();
        let overlap = if self.policy == Policy::Leveled {
            self.levels[destination].bytes() * self.scenario.overlap
        } else {
            0.0
        };
        let destination_tombstones = self.levels[destination].tombstones();
        let overlap_tombstones = if self.levels[destination].bytes() > 0.0 {
            destination_tombstones * (overlap / self.levels[destination].bytes())
        } else {
            0.0
        };

        let bytes_read = source_bytes + overlap;
        let tombstones_read = source_tombstones + overlap_tombstones;
        let drops_tombstones = destination + 1 == self.levels.len();
        let dropped_tombstones = if drops_tombstones {
            tombstones_read
        } else {
            0.0
        };
        let output_bytes = (bytes_read - dropped_tombstones).max(0.0);
        let output_tombstones = (tombstones_read - dropped_tombstones).max(0.0);

        self.compaction_events += 1;
        self.compaction_read_bytes += bytes_read;
        self.compaction_write_bytes += output_bytes;
        self.levels[level].compaction_events += 1;
        self.levels[level].compaction_read_bytes += source_bytes;
        self.levels[destination].compaction_read_bytes += overlap;
        self.levels[destination].compaction_write_bytes += output_bytes;

        let dest = &mut self.levels[destination];
        if self.policy == Policy::Leveled {
            // Overlapping destination bytes are rewritten into the output.
            // The untouched destination remainder remains in place. Since a
            // leveled run is non-overlapping, model the resulting fragments as
            // one logical run while retaining all bytes in the level total.
            let old_bytes = dest.bytes();
            let old_tombstones = dest.tombstones();
            let remaining_bytes = (old_bytes - overlap).max(0.0);
            let remaining_tombstones = (old_tombstones - overlap_tombstones).max(0.0);
            let combined_bytes = remaining_bytes + output_bytes;
            let combined_tombstones = remaining_tombstones + output_tombstones;
            dest.runs.clear();
            if combined_bytes > 0.0 {
                dest.runs.push(Run {
                    bytes: combined_bytes,
                    tombstone_bytes: combined_tombstones.min(combined_bytes),
                });
            }
        } else if output_bytes > 0.0 {
            dest.runs.push(Run {
                bytes: output_bytes,
                tombstone_bytes: output_tombstones.min(output_bytes),
            });
        }

        self.maybe_compact(destination)
    }
}

/// Simulate one bounded compaction schedule and calculate amplification and
/// cost metrics for its final state.
pub fn simulate(scenario: &Scenario, policy: Policy) -> Result<Plan, String> {
    scenario.validate()?;
    let ingest_bytes = scenario.workload.ingest_bytes_per_sec * scenario.workload.horizon_seconds;
    if !ingest_bytes.is_finite() {
        return Err("total ingest bytes overflow the supported numeric range".into());
    }
    let flush_capacity = scenario.base_level_bytes as f64;
    let flush_count = if ingest_bytes == 0.0 {
        0.0
    } else {
        (ingest_bytes / flush_capacity).ceil()
    };
    if !flush_count.is_finite() || flush_count > MAX_SIMULATION_EVENTS as f64 {
        return Err(format!(
            "schedule exceeds the {MAX_SIMULATION_EVENTS} event simulation bound"
        ));
    }

    let mut scheduler = Scheduler::new(scenario, policy);
    let mut remaining_bytes = ingest_bytes;
    for flush_index in 0..flush_count as u64 {
        let bytes = if flush_index + 1 == flush_count as u64 {
            remaining_bytes
        } else {
            flush_capacity
        };
        if bytes > 0.0 {
            scheduler.flush(bytes)?;
            remaining_bytes = (remaining_bytes - bytes).max(0.0);
        }
    }

    let stored_bytes: f64 = scheduler.levels.iter().map(LevelState::bytes).sum();
    let stored_tombstones: f64 = scheduler.levels.iter().map(LevelState::tombstones).sum();
    let ideal_live_bytes = ingest_bytes * (1.0 - scenario.workload.tombstone_fraction);
    let read_amplification: f64 = scheduler
        .levels
        .iter()
        .map(|level| level.runs.len() as f64)
        .sum();
    let write_amplification = if ingest_bytes > 0.0 {
        (ingest_bytes + scheduler.compaction_write_bytes) / ingest_bytes
    } else {
        0.0
    };
    let space_amplification = if ingest_bytes > 0.0 {
        if ideal_live_bytes > 0.0 {
            stored_bytes / ideal_live_bytes
        } else {
            // With an all-tombstone workload, use incoming bytes as the
            // denominator so retained tombstones still report their fraction.
            stored_bytes / ingest_bytes
        }
    } else {
        0.0
    };

    let horizon = scenario.workload.horizon_seconds;
    // A point lookup probes one index-byte-equivalent per candidate run; a
    // range query scans the modeled retained bytes. Query widths are not part
    // of the input model, so this gives a deterministic normalized cost.
    let query_read_bytes = (scenario.workload.point_reads_per_sec * read_amplification
        + scenario.workload.range_reads_per_sec * stored_bytes)
        * horizon;
    let read_bytes = scheduler.compaction_read_bytes + query_read_bytes;
    let physical_write_bytes = ingest_bytes + scheduler.compaction_write_bytes;
    let read_cost = read_bytes * scenario.storage_costs.read_cost_per_byte;
    let write_cost = physical_write_bytes * scenario.storage_costs.write_cost_per_byte;
    // Uniform ingest is approximated as linear growth from an empty store, so
    // average retained space is half the final retained bytes.
    let storage_cost =
        stored_bytes * horizon * 0.5 * scenario.storage_costs.storage_cost_per_byte_second;
    let total_cost = read_cost + write_cost + storage_cost;
    for value in [
        stored_bytes,
        stored_tombstones,
        read_amplification,
        write_amplification,
        space_amplification,
        read_cost,
        write_cost,
        storage_cost,
        total_cost,
    ] {
        if !value.is_finite() {
            return Err("computed plan metric overflowed the supported numeric range".into());
        }
    }

    let levels: Vec<LevelMetrics> = scheduler
        .levels
        .iter()
        .enumerate()
        .map(|(index, state)| {
            let level_bytes = state.bytes();
            LevelMetrics {
                level: index,
                capacity_bytes: scenario
                    .level_capacity_bytes(index)
                    .expect("scenario validation checked capacities"),
                stored_bytes: level_bytes,
                tombstone_bytes: state.tombstones(),
                runs: state.runs.len(),
                read_amplification: state.runs.len() as f64,
                write_amplification: if ingest_bytes > 0.0 {
                    (state.flush_write_bytes + state.compaction_write_bytes) / ingest_bytes
                } else {
                    0.0
                },
                space_amplification: if ideal_live_bytes > 0.0 {
                    level_bytes / ideal_live_bytes
                } else if ingest_bytes > 0.0 {
                    level_bytes / ingest_bytes
                } else {
                    0.0
                },
                compaction_events: state.compaction_events,
                compaction_read_bytes: state.compaction_read_bytes,
                compaction_write_bytes: state.compaction_write_bytes,
                flush_write_bytes: state.flush_write_bytes,
            }
        })
        .collect();

    let metrics = PlanMetrics {
        ingest_bytes,
        physical_write_bytes,
        compaction_read_bytes: scheduler.compaction_read_bytes,
        compaction_write_bytes: scheduler.compaction_write_bytes,
        write_amplification,
        read_amplification,
        space_amplification,
        read_cost,
        write_cost,
        storage_cost,
        total_cost,
    };
    let (bottleneck, infeasibility_reasons) = attribute_constraints(scenario, &metrics);
    Ok(Plan {
        policy,
        metrics,
        levels,
        compaction_events: scheduler.compaction_events,
        compaction_read_bytes: scheduler.compaction_read_bytes,
        compaction_write_bytes: scheduler.compaction_write_bytes,
        bottleneck,
        feasible: infeasibility_reasons.is_empty(),
        infeasibility_reasons,
    })
}

fn attribute_constraints(scenario: &Scenario, metrics: &PlanMetrics) -> (String, Vec<String>) {
    let checks = [
        (
            "write_amplification",
            metrics.write_amplification,
            scenario.constraints.max_write_amp,
        ),
        (
            "read_amplification",
            metrics.read_amplification,
            scenario.constraints.max_read_amp,
        ),
        (
            "space_amplification",
            metrics.space_amplification,
            scenario.constraints.max_space_amp,
        ),
    ];
    let mut reasons = Vec::new();
    let mut worst: Option<(&str, f64)> = None;
    for (name, value, limit) in checks {
        if let Some(limit) = limit {
            let utilization = value / limit;
            if utilization > 1.0 {
                reasons.push(format!(
                    "{name} {:.6} exceeds configured limit {:.6}",
                    value, limit
                ));
            }
            if worst.is_none_or(|(_, previous)| utilization > previous) {
                worst = Some((name, utilization));
            }
        }
    }
    if let Some((name, _)) = worst {
        return (name.to_string(), reasons);
    }

    let raw_metrics = [
        ("write_amplification", metrics.write_amplification),
        ("read_amplification", metrics.read_amplification),
        ("space_amplification", metrics.space_amplification),
    ];
    let mut largest = raw_metrics[0];
    for item in raw_metrics.into_iter().skip(1) {
        if item.1 > largest.1 {
            largest = item;
        }
    }
    (largest.0.to_string(), reasons)
}

#[cfg(test)]
mod tests {
    use super::simulate;
    use crate::model::{Constraints, Policy, Scenario, StorageCosts, Workload};

    fn fixture() -> Scenario {
        Scenario {
            name: "policy-ordering".into(),
            level_count: 3,
            base_level_bytes: 1_000,
            size_ratio: 4,
            overlap: 0.5,
            workload: Workload {
                ingest_bytes_per_sec: 100.0,
                point_reads_per_sec: 10.0,
                range_reads_per_sec: 1.0,
                horizon_seconds: 150.0,
                tombstone_fraction: 0.1,
            },
            storage_costs: StorageCosts {
                read_cost_per_byte: 1.0,
                write_cost_per_byte: 1.0,
                storage_cost_per_byte_second: 0.000_001,
            },
            constraints: Constraints::default(),
        }
    }

    #[test]
    fn tiered_batches_writes_and_exposes_more_read_runs_deterministically() {
        let input = fixture();
        let leveled = simulate(&input, Policy::Leveled).unwrap();
        let tiered = simulate(&input, Policy::Tiered).unwrap();
        assert!(tiered.metrics.write_amplification < leveled.metrics.write_amplification);
        assert!(tiered.metrics.read_amplification > leveled.metrics.read_amplification);

        let first = serde_json::to_vec(&simulate(&input, Policy::Tiered).unwrap()).unwrap();
        let second = serde_json::to_vec(&simulate(&input, Policy::Tiered).unwrap()).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn zero_ingest_is_defined_and_oversized_schedules_are_bounded() {
        let mut input = fixture();
        input.workload.ingest_bytes_per_sec = 0.0;
        let plan = simulate(&input, Policy::Tiered).unwrap();
        assert_eq!(plan.metrics.write_amplification, 0.0);
        assert_eq!(plan.metrics.space_amplification, 0.0);
        assert_eq!(plan.metrics.read_amplification, 0.0);

        input.workload.ingest_bytes_per_sec = 1_000_000.0;
        assert!(simulate(&input, Policy::Leveled)
            .unwrap_err()
            .contains("event simulation bound"));
    }

    #[test]
    fn bottom_compaction_reclaims_tombstones_and_reports_constraint_failure() {
        let mut input = fixture();
        input.level_count = 2;
        input.workload.ingest_bytes_per_sec = 1_000.0;
        input.workload.horizon_seconds = 4.0;
        input.workload.tombstone_fraction = 1.0;
        let cleaned = simulate(&input, Policy::Tiered).unwrap();
        assert_eq!(cleaned.metrics.space_amplification, 0.0);
        assert!(cleaned
            .levels
            .iter()
            .all(|level| level.tombstone_bytes == 0.0));

        input.workload.tombstone_fraction = 0.1;
        input.constraints.max_write_amp = Some(1_000.0);
        input.constraints.max_read_amp = Some(0.5);
        input.constraints.max_space_amp = Some(1_000.0);
        let rejected = simulate(&input, Policy::Leveled).unwrap();
        assert!(!rejected.feasible);
        assert_eq!(rejected.bottleneck, "read_amplification");
        assert_eq!(rejected.infeasibility_reasons.len(), 1);
    }
}
