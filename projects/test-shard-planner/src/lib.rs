use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TestCase {
    pub id: String,
    #[serde(default)]
    pub setup_key: Option<String>,
    #[serde(default)]
    pub setup_cost_ms: u64,
    #[serde(default)]
    pub affinity: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub tests: Vec<TestCase>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HistoricalDurations {
    pub durations_ms: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlannerConfig {
    pub shard_count: usize,
    pub fallback_duration_ms: u64,
    #[serde(default = "default_improvement_passes")]
    pub improvement_passes: usize,
}
fn default_improvement_passes() -> usize {
    4
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    pub version: u32,
    pub inventory: Inventory,
    pub history: HistoricalDurations,
    pub config: PlannerConfig,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Assignment {
    pub test_id: String,
    pub duration_ms: u64,
    pub affinity: Option<String>,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ShardReport {
    pub shard: usize,
    pub assignments: Vec<Assignment>,
    pub test_duration_ms: u64,
    pub setup_cost_ms: u64,
    pub predicted_duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PlanReport {
    pub version: u32,
    pub shards: Vec<ShardReport>,
    pub makespan_ms: u64,
    pub imbalance_ms: u64,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone)]
struct Unit {
    key: String,
    tests: Vec<(TestCase, u64, bool)>,
    duration: u64,
}

impl PlanRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err(format!("unsupported version {}", self.version));
        }
        if self.config.shard_count == 0 {
            return Err("shard_count must be positive".into());
        }
        let mut ids = BTreeSet::new();
        for test in &self.inventory.tests {
            if test.id.trim().is_empty() {
                return Err("test id must not be empty".into());
            }
            if !ids.insert(test.id.as_str()) {
                return Err(format!("duplicate test id {}", test.id));
            }
            if test
                .setup_key
                .as_deref()
                .is_some_and(|key| key.trim().is_empty())
            {
                return Err(format!("test {} has an empty setup_key", test.id));
            }
            if test
                .affinity
                .as_deref()
                .is_some_and(|key| key.trim().is_empty())
            {
                return Err(format!("test {} has an empty affinity", test.id));
            }
        }
        for id in self.history.durations_ms.keys() {
            if !ids.contains(id.as_str()) {
                return Err(format!("duration supplied for unknown test {id}"));
            }
        }
        if self
            .inventory
            .tests
            .iter()
            .any(|test| test.setup_key.is_some() && test.setup_cost_ms > 0)
        {
            for test in &self.inventory.tests {
                if let Some(key) = &test.setup_key {
                    if self.inventory.tests.iter().any(|other| {
                        other.setup_key.as_ref() == Some(key)
                            && other.setup_cost_ms != test.setup_cost_ms
                    }) {
                        return Err(format!("setup key {key} has conflicting costs"));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn plan(&self) -> Result<PlanReport, String> {
        self.validate()?;
        let mut diagnostics = Vec::new();
        let mut by_affinity = BTreeMap::<String, Vec<(TestCase, u64, bool)>>::new();
        let mut units = Vec::<Unit>::new();
        let mut standalone = Vec::new();
        for test in &self.inventory.tests {
            let (duration, missing) = match self.history.durations_ms.get(&test.id) {
                Some(duration) => (*duration, false),
                None => {
                    diagnostics.push(format!(
                        "missing_duration:{}:fallback={}ms",
                        test.id, self.config.fallback_duration_ms
                    ));
                    (self.config.fallback_duration_ms, true)
                }
            };
            if let Some(affinity) = &test.affinity {
                by_affinity.entry(affinity.clone()).or_default().push((
                    test.clone(),
                    duration,
                    missing,
                ));
            } else {
                standalone.push((test.clone(), duration, missing));
            }
        }
        for (affinity, tests) in by_affinity {
            units.push(make_unit(format!("affinity:{affinity}"), tests));
        }
        for test in standalone {
            units.push(make_unit(format!("test:{}", test.0.id), vec![test]));
        }
        units.sort_by(|a, b| b.duration.cmp(&a.duration).then_with(|| a.key.cmp(&b.key)));
        if units.len() > self.config.shard_count
            && units.iter().any(|unit| unit.key.starts_with("affinity:"))
        {
            diagnostics.push(format!(
                "affinity_groups={} assigned across {} shards; each group remains indivisible",
                units
                    .iter()
                    .filter(|unit| unit.key.starts_with("affinity:"))
                    .count(),
                self.config.shard_count
            ));
        }
        if !self.inventory.tests.is_empty()
            && self.config.fallback_duration_ms == 0
            && !diagnostics.is_empty()
        {
            diagnostics
                .push("missing durations use a zero fallback and may understate makespan".into());
        }
        let mut shard_units = vec![Vec::<usize>::new(); self.config.shard_count];
        let mut shard_loads = vec![0_u64; self.config.shard_count];
        let mut setup_keys = vec![BTreeSet::<String>::new(); self.config.shard_count];
        for (unit_index, unit) in units.iter().enumerate() {
            let shard = (0..self.config.shard_count)
                .min_by_key(|&index| {
                    let added_setup: u64 = unit
                        .tests
                        .iter()
                        .filter_map(|(test, _, _)| test.setup_key.as_ref())
                        .filter(|key| !setup_keys[index].contains(*key))
                        .map(|key| {
                            self.inventory
                                .tests
                                .iter()
                                .find(|test| test.setup_key.as_ref() == Some(key))
                                .map_or(0, |test| test.setup_cost_ms)
                        })
                        .sum();
                    (
                        shard_loads[index]
                            .saturating_add(unit.duration)
                            .saturating_add(added_setup),
                        index,
                    )
                })
                .unwrap_or(0);
            for (test, _, _) in &unit.tests {
                if let Some(key) = &test.setup_key {
                    setup_keys[shard].insert(key.clone());
                }
            }
            let setup = setup_total(&setup_keys[shard], &self.inventory);
            shard_loads[shard] = duration_total(&shard_units[shard], &units)
                .saturating_add(setup)
                .saturating_add(unit.duration);
            shard_units[shard].push(unit_index);
        }
        improve(
            &mut shard_units,
            &units,
            &self.inventory,
            self.config.improvement_passes,
        );
        let mut shards = Vec::with_capacity(self.config.shard_count);
        for (index, unit_indices) in shard_units.iter().enumerate() {
            let keys: BTreeSet<String> = unit_indices
                .iter()
                .flat_map(|&unit_index| {
                    units[unit_index]
                        .tests
                        .iter()
                        .filter_map(|(test, _, _)| test.setup_key.clone())
                })
                .collect();
            let setup_cost_ms = setup_total(&keys, &self.inventory);
            let test_duration_ms = duration_total(unit_indices, &units);
            let assignments = unit_indices.iter().flat_map(|&unit_index| {
                let unit = &units[unit_index];
                unit.tests.iter().map(move |(test, duration, missing)| Assignment {
                    test_id: test.id.clone(), duration_ms: *duration, affinity: test.affinity.clone(),
                    explanation: if *missing { format!("{} assigned with configured fallback duration", unit.key) } else { format!("{} assigned by descending duration and least-loaded-shard placement", unit.key) },
                })
            }).collect();
            shards.push(ShardReport {
                shard: index,
                assignments,
                test_duration_ms,
                setup_cost_ms,
                predicted_duration_ms: test_duration_ms.saturating_add(setup_cost_ms),
            });
        }
        let makespan_ms = shards
            .iter()
            .map(|shard| shard.predicted_duration_ms)
            .max()
            .unwrap_or(0);
        let minimum = shards
            .iter()
            .map(|shard| shard.predicted_duration_ms)
            .min()
            .unwrap_or(0);
        let imbalance_ms = makespan_ms.saturating_sub(minimum);
        if makespan_ms > 0 && imbalance_ms.saturating_mul(2) > makespan_ms {
            diagnostics.push(format!("skewed_workload: shard duration spread {imbalance_ms}ms exceeds half the makespan {makespan_ms}ms"));
        }
        if self.inventory.tests.is_empty() {
            diagnostics.push("empty_inventory".into());
        }
        if shards.len() > 1 && self.inventory.tests.len() < shards.len() {
            diagnostics.push(format!(
                "{} shards receive no tests for {} inventory entries",
                shards.len() - self.inventory.tests.len(),
                self.inventory.tests.len()
            ));
        }
        Ok(PlanReport {
            version: 1,
            shards,
            makespan_ms,
            imbalance_ms,
            diagnostics,
        })
    }
}

fn make_unit(key: String, tests: Vec<(TestCase, u64, bool)>) -> Unit {
    let duration = tests
        .iter()
        .map(|(_, duration, _)| *duration)
        .fold(0, u64::saturating_add);
    Unit {
        key,
        tests,
        duration,
    }
}
fn setup_total(keys: &BTreeSet<String>, inventory: &Inventory) -> u64 {
    keys.iter()
        .filter_map(|key| {
            inventory
                .tests
                .iter()
                .find(|test| test.setup_key.as_ref() == Some(key))
        })
        .map(|test| test.setup_cost_ms)
        .fold(0, u64::saturating_add)
}
fn duration_total(indices: &[usize], units: &[Unit]) -> u64 {
    indices
        .iter()
        .map(|&index| units[index].duration)
        .fold(0, u64::saturating_add)
}
fn load(indices: &[usize], units: &[Unit], inventory: &Inventory) -> u64 {
    let keys: BTreeSet<String> = indices
        .iter()
        .flat_map(|&index| {
            units[index]
                .tests
                .iter()
                .filter_map(|(test, _, _)| test.setup_key.clone())
        })
        .collect();
    duration_total(indices, units).saturating_add(setup_total(&keys, inventory))
}
fn improve(shards: &mut [Vec<usize>], units: &[Unit], inventory: &Inventory, passes: usize) {
    for _ in 0..passes {
        let mut best: Option<(u64, usize, usize, usize)> = None;
        let current = shards
            .iter()
            .map(|shard| load(shard, units, inventory))
            .max()
            .unwrap_or(0);
        for from in 0..shards.len() {
            for position in 0..shards[from].len() {
                let unit = shards[from][position];
                for to in 0..shards.len() {
                    if to == from {
                        continue;
                    }
                    let mut proposed: Vec<Vec<usize>> = shards.to_vec();
                    proposed[from].remove(position);
                    proposed[to].push(unit);
                    let makespan = proposed
                        .iter()
                        .map(|shard| load(shard, units, inventory))
                        .max()
                        .unwrap_or(0);
                    let candidate = (makespan, unit, from, to);
                    if makespan < current && best.as_ref().is_none_or(|prior| candidate < *prior) {
                        best = Some(candidate);
                    }
                }
            }
        }
        let Some((_, unit, from, to)) = best else {
            break;
        };
        let position = shards[from]
            .iter()
            .position(|&value| value == unit)
            .unwrap();
        shards[from].remove(position);
        shards[to].push(unit);
        shards[to].sort_unstable();
    }
}
