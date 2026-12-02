use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Relation {
    pub rows: u64,
    pub row_width_bytes: u32,
    pub key_width_bytes: u32,
    pub distinct_keys: u64,
    /// Fraction of rows in the most frequent key, in [0, 1].
    pub max_key_fraction: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hardware {
    pub memory_budget_bytes: u64,
    pub hash_entry_overhead_bytes: u32,
    pub simd_lanes: u16,
    pub cycles_per_row: f64,
    pub memory_bandwidth_bytes_per_cycle: f64,
    pub spill_bandwidth_bytes_per_cycle: f64,
    pub compare_cycles_per_row: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub schema_version: u32,
    pub left: Relation,
    pub right: Relation,
    pub hardware: Hardware,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Hash,
    PartitionedHash,
    SortMerge,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub strategy: Strategy,
    pub estimated_cycles: f64,
    pub build_bytes: u64,
    pub spill_bytes: u64,
    pub partitions: u32,
    pub vectorized_rows: u64,
    pub scalar_rows: u64,
    pub risk_flags: Vec<String>,
    pub rationale: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub schema_version: u32,
    pub selected: Candidate,
    pub candidates: Vec<Candidate>,
}

fn validate_relation(name: &str, relation: &Relation) -> Result<(), String> {
    if relation.rows == 0 {
        return Err(format!("{name}.rows must be positive"));
    }
    if relation.row_width_bytes == 0
        || relation.key_width_bytes == 0
        || relation.key_width_bytes > relation.row_width_bytes
    {
        return Err(format!(
            "{name} widths must be positive and key width cannot exceed row width"
        ));
    }
    if relation.distinct_keys == 0 || relation.distinct_keys > relation.rows {
        return Err(format!("{name}.distinct_keys must be in 1..=rows"));
    }
    if !relation.max_key_fraction.is_finite()
        || !(0.0..=1.0).contains(&relation.max_key_fraction)
        || relation.max_key_fraction * relation.rows as f64 + 1e-9
            < relation.rows as f64 / relation.distinct_keys as f64
    {
        return Err(format!(
            "{name}.max_key_fraction is inconsistent with key cardinality"
        ));
    }
    Ok(())
}

impl Input {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!(
                "unsupported schema_version {}",
                self.schema_version
            ));
        }
        validate_relation("left", &self.left)?;
        validate_relation("right", &self.right)?;
        let h = &self.hardware;
        if h.memory_budget_bytes == 0 || h.hash_entry_overhead_bytes == 0 || h.simd_lanes == 0 {
            return Err("memory budget, hash overhead, and SIMD lanes must be positive".into());
        }
        for (name, value) in [
            ("cycles_per_row", h.cycles_per_row),
            (
                "memory_bandwidth_bytes_per_cycle",
                h.memory_bandwidth_bytes_per_cycle,
            ),
            (
                "spill_bandwidth_bytes_per_cycle",
                h.spill_bandwidth_bytes_per_cycle,
            ),
            ("compare_cycles_per_row", h.compare_cycles_per_row),
        ] {
            if !value.is_finite() || value <= 0.0 {
                return Err(format!("{name} must be finite and positive"));
            }
        }
        Ok(())
    }
}

fn checked_bytes(rows: u64, width: u64) -> Result<u64, String> {
    rows.checked_mul(width)
        .ok_or_else(|| "relation size overflows u64".into())
}

fn candidate(strategy: Strategy, input: &Input) -> Result<Candidate, String> {
    let (build, probe) = if input.left.rows <= input.right.rows {
        (&input.left, &input.right)
    } else {
        (&input.right, &input.left)
    };
    let h = &input.hardware;
    let entry_width = u64::from(build.row_width_bytes)
        + u64::from(build.key_width_bytes)
        + u64::from(h.hash_entry_overhead_bytes);
    let build_bytes = checked_bytes(build.rows, entry_width)?;
    let probe_bytes = checked_bytes(probe.rows, u64::from(probe.row_width_bytes))?;
    let all_bytes = build_bytes
        .checked_add(probe_bytes)
        .ok_or("traffic overflows u64")?;
    let (spill_bytes, partitions, hash_cycles) = match strategy {
        Strategy::Hash => {
            let spill = build_bytes.saturating_sub(h.memory_budget_bytes);
            let cycles = (build.rows + probe.rows) as f64 * h.cycles_per_row
                + all_bytes as f64 / h.memory_bandwidth_bytes_per_cycle
                + spill as f64 * 2.0 / h.spill_bandwidth_bytes_per_cycle;
            (spill, 1, cycles)
        }
        Strategy::PartitionedHash => {
            let required =
                build_bytes.saturating_add(h.memory_budget_bytes - 1) / h.memory_budget_bytes;
            let partitions = required.max(2).min(u64::from(u32::MAX)) as u32;
            let partition_traffic = all_bytes
                .checked_mul(2)
                .ok_or("partition traffic overflows u64")?;
            let spill = partition_traffic;
            let cycles = (build.rows + probe.rows) as f64 * h.cycles_per_row
                + partition_traffic as f64 / h.spill_bandwidth_bytes_per_cycle
                + all_bytes as f64 / h.memory_bandwidth_bytes_per_cycle;
            (spill, partitions, cycles)
        }
        Strategy::SortMerge => {
            let rows = build.rows + probe.rows;
            let levels = (rows as f64).log2().max(1.0);
            let sort = rows as f64 * levels * h.compare_cycles_per_row;
            let external = if all_bytes > h.memory_budget_bytes {
                all_bytes as f64 * 2.0 / h.spill_bandwidth_bytes_per_cycle
            } else {
                0.0
            };
            (
                if external > 0.0 {
                    all_bytes
                        .checked_mul(2)
                        .ok_or("sort spill traffic overflows u64")?
                } else {
                    0
                },
                1,
                sort + rows as f64 * h.cycles_per_row + external,
            )
        }
    };
    let skew = build.max_key_fraction > (4.0 / build.distinct_keys as f64).max(0.01);
    let vectorized_rows = probe.rows / u64::from(h.simd_lanes) * u64::from(h.simd_lanes);
    let scalar_rows = probe.rows - vectorized_rows;
    let vector_cost =
        vectorized_rows as f64 * h.cycles_per_row * 0.55 + scalar_rows as f64 * h.cycles_per_row;
    let mut risks = Vec::new();
    let mut rationale = Vec::new();
    if build_bytes > h.memory_budget_bytes {
        risks.push("build_working_set_exceeds_memory_budget".into());
        rationale.push(format!(
            "build requires {build_bytes} bytes against {} bytes of memory",
            h.memory_budget_bytes
        ));
    }
    if skew {
        risks.push("high_key_skew".into());
        rationale.push(format!(
            "largest key is {:.1}% of build rows",
            build.max_key_fraction * 100.0
        ));
    }
    if scalar_rows > 0 {
        rationale.push(format!(
            "{vectorized_rows} probe rows vectorize in groups of {}, {scalar_rows} use scalar tail",
            h.simd_lanes
        ));
    }
    if spill_bytes > 0 {
        rationale.push(format!("estimated spill traffic is {spill_bytes} bytes"));
    }
    if matches!(strategy, Strategy::PartitionedHash) {
        rationale.push(format!(
            "partition into {partitions} chunks to bound hash working set"
        ));
    }
    if matches!(strategy, Strategy::SortMerge) {
        rationale.push("sort both inputs, then perform ordered merge".into());
    }
    Ok(Candidate {
        strategy,
        estimated_cycles: hash_cycles + vector_cost,
        build_bytes,
        spill_bytes,
        partitions,
        vectorized_rows,
        scalar_rows,
        risk_flags: risks,
        rationale,
    })
}

pub fn plan(input: &Input) -> Result<Plan, String> {
    input.validate()?;
    let mut candidates = vec![
        candidate(Strategy::Hash, input)?,
        candidate(Strategy::PartitionedHash, input)?,
        candidate(Strategy::SortMerge, input)?,
    ];
    candidates.sort_by(|a, b| {
        a.estimated_cycles
            .total_cmp(&b.estimated_cycles)
            .then_with(|| format!("{:?}", a.strategy).cmp(&format!("{:?}", b.strategy)))
    });
    Ok(Plan {
        schema_version: 1,
        selected: candidates[0].clone(),
        candidates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(budget: u64) -> Input {
        Input {
            schema_version: 1,
            left: Relation {
                rows: 100_000,
                row_width_bytes: 64,
                key_width_bytes: 8,
                distinct_keys: 80_000,
                max_key_fraction: 0.000_1,
            },
            right: Relation {
                rows: 300_000,
                row_width_bytes: 48,
                key_width_bytes: 8,
                distinct_keys: 90_000,
                max_key_fraction: 0.000_2,
            },
            hardware: Hardware {
                memory_budget_bytes: budget,
                hash_entry_overhead_bytes: 16,
                simd_lanes: 8,
                cycles_per_row: 4.0,
                memory_bandwidth_bytes_per_cycle: 32.0,
                spill_bandwidth_bytes_per_cycle: 4.0,
                compare_cycles_per_row: 2.0,
            },
        }
    }
    #[test]
    fn spills_are_explained_and_strategy_choice_respects_memory() {
        let roomy = plan(&input(64_000_000)).unwrap();
        let mut constrained = input(1_000_000);
        constrained.hardware.compare_cycles_per_row = 0.05;
        let tight = plan(&constrained).unwrap();
        assert_eq!(roomy.selected.strategy, Strategy::Hash);
        assert_eq!(tight.selected.strategy, Strategy::Hash);
        assert!(tight
            .selected
            .risk_flags
            .contains(&"build_working_set_exceeds_memory_budget".to_string()));
        assert!(tight
            .candidates
            .iter()
            .any(|c| c.spill_bytes > 0 && c.rationale.iter().any(|r| r.contains("spill traffic"))));
        assert!(tight.candidates.iter().any(|c| c
            .risk_flags
            .iter()
            .any(|r| r == "build_working_set_exceeds_memory_budget")));
    }
    #[test]
    fn rejects_invalid_stats_and_reports_skew() {
        let mut data = input(8_000_000);
        data.left.max_key_fraction = 0.9;
        assert!(plan(&data)
            .unwrap()
            .selected
            .risk_flags
            .contains(&"high_key_skew".to_string()));
        data.left.distinct_keys = 0;
        assert!(plan(&data).unwrap_err().contains("distinct_keys"));
    }
    #[test]
    fn rankings_are_deterministic() {
        let data = input(8_000_000);
        assert_eq!(
            serde_json::to_vec(&plan(&data).unwrap()).unwrap(),
            serde_json::to_vec(&plan(&data).unwrap()).unwrap()
        );
    }
}
