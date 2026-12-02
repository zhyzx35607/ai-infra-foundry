use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;
pub const REPORT_VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u32,
    pub id: String,
    pub allocations: Vec<Allocation>,
    #[serde(default)]
    pub non_aliasing: Vec<[String; 2]>,
    #[serde(default)]
    pub pool_capacities: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub id: String,
    pub size_bytes: u64,
    pub start: u64,
    pub end: u64,
    #[serde(default = "default_alignment")]
    pub alignment: u64,
    #[serde(default = "default_pool")]
    pub pool: String,
}

fn default_alignment() -> u64 { 1 }
fn default_pool() -> String { "device".to_string() }

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub report_version: u32,
    pub workload_id: String,
    pub baseline_peak_bytes: u64,
    pub planned_peak_bytes: u64,
    pub estimated_savings_bytes: u64,
    pub peak_by_pool: BTreeMap<String, u64>,
    pub fragmentation_by_pool: BTreeMap<String, u64>,
    pub placements: Vec<Placement>,
    pub infeasible: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Placement {
    pub allocation_id: String,
    pub pool: String,
    pub offset_bytes: u64,
    pub slot_id: String,
    pub reused_from: Option<String>,
}

impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION { return Err(format!("unsupported schema_version {}, expected {}", self.schema_version, SCHEMA_VERSION)); }
        if self.id.trim().is_empty() { return Err("workload id must not be empty".into()); }
        let mut ids = BTreeSet::new();
        for a in &self.allocations {
            if a.id.trim().is_empty() || !ids.insert(a.id.as_str()) { return Err(format!("allocation id '{}' is empty or duplicated", a.id)); }
            if a.size_bytes == 0 { return Err(format!("allocation '{}' size_bytes must be positive", a.id)); }
            if a.start >= a.end { return Err(format!("allocation '{}' has invalid lifetime: start must be less than end", a.id)); }
            if a.alignment == 0 || !a.alignment.is_power_of_two() { return Err(format!("allocation '{}' alignment must be a positive power of two", a.id)); }
            a.size_bytes.checked_add(a.alignment - 1).ok_or_else(|| format!("allocation '{}' aligned size overflows u64", a.id))?;
            if a.pool.trim().is_empty() { return Err(format!("allocation '{}' pool must not be empty", a.id)); }
        }
        for pair in &self.non_aliasing {
            if pair[0] == pair[1] || !ids.contains(pair[0].as_str()) || !ids.contains(pair[1].as_str()) {
                return Err(format!("non_aliasing pair ('{}', '{}') must name two distinct allocations", pair[0], pair[1]));
            }
        }
        for (pool, capacity) in &self.pool_capacities {
            if pool.trim().is_empty() || *capacity == 0 { return Err("pool capacities require nonempty names and positive byte counts".into()); }
        }
        Ok(())
    }

    pub fn analyze(&self) -> Result<Report, String> {
        self.validate()?;
        let mut events: BTreeMap<u64, Vec<(bool, usize)>> = BTreeMap::new();
        for (i, a) in self.allocations.iter().enumerate() {
            events.entry(a.start).or_default().push((true, i));
            events.entry(a.end).or_default().push((false, i));
        }
        let mut active = BTreeSet::new();
        let mut peak_by_pool = BTreeMap::<String, u64>::new();
        for (_, changes) in events {
            for (is_start, i) in changes.iter().filter(|(start, _)| !start) { let _ = is_start; active.remove(i); }
            for (is_start, i) in changes.iter().filter(|(start, _)| *start) { let _ = is_start; active.insert(*i); }
            let mut occupancy = BTreeMap::<String, u64>::new();
            for &i in &active {
                let a = &self.allocations[i];
                let bytes = occupancy.entry(a.pool.clone()).or_default();
                *bytes = bytes.checked_add(a.size_bytes).ok_or_else(|| format!("active occupancy overflows in pool '{}'", a.pool))?;
            }
            for (pool, bytes) in occupancy { peak_by_pool.entry(pool).and_modify(|peak| *peak = (*peak).max(bytes)).or_insert(bytes); }
        }
        let baseline_peak_bytes = peak_by_pool.values().try_fold(0u64, |sum, n| sum.checked_add(*n)).ok_or("total peak memory overflows u64")?;

        let mut constraints = BTreeSet::<(String, String)>::new();
        for p in &self.non_aliasing { constraints.insert(sorted_pair(&p[0], &p[1])); }
        let mut ordered: Vec<&Allocation> = self.allocations.iter().collect();
        ordered.sort_by(|a,b| a.pool.cmp(&b.pool).then(a.start.cmp(&b.start)).then(b.size_bytes.cmp(&a.size_bytes)).then(a.id.cmp(&b.id)));
        let mut slots: Vec<Slot> = Vec::new();
        let mut placements = Vec::new();
        for a in ordered {
            let compatible = |slot: &Slot| slot.pool == a.pool && slot.size >= a.size_bytes && slot.offset.is_multiple_of(a.alignment)
                && slot.members.iter().all(|id| !lifetimes_overlap(a, self.allocation(id).unwrap()) && !constraints.contains(&sorted_pair(&a.id, id)));
            let selected = slots.iter().position(compatible);
            let (slot_index, reused_from) = if let Some(i) = selected {
                (i, Some(slots[i].members.last().cloned().unwrap_or_default()))
            } else {
                let mut end = 0u64;
                for s in slots.iter().filter(|s| s.pool == a.pool) {
                    end = end.max(s.offset.checked_add(s.size).ok_or("slot extent overflows u64")?);
                }
                let offset = align_up(end, a.alignment)?;
                let padded = align_up(a.size_bytes, a.alignment)?;
                let slot_size = padded;
                slots.push(Slot { pool: a.pool.clone(), offset, size: slot_size, members: Vec::new() });
                (slots.len() - 1, None)
            };
            let slot = &mut slots[slot_index];
            slot.members.push(a.id.clone());
            placements.push(Placement { allocation_id: a.id.clone(), pool: a.pool.clone(), offset_bytes: slot.offset, slot_id: format!("{}:{}", a.pool, slot_index), reused_from });
        }
        let mut extent_by_pool = BTreeMap::<String, u64>::new();
        for s in &slots {
            let end = s.offset.checked_add(s.size).ok_or("planned pool extent overflows u64")?;
            extent_by_pool.entry(s.pool.clone()).and_modify(|n| *n = (*n).max(end)).or_insert(end);
        }
        let planned_peak_bytes = peak_by_pool.values().try_fold(0u64, |sum,n| sum.checked_add(*n)).ok_or("planned peak memory overflows u64")?;
        let mut infeasible = Vec::new();
        for (pool, cap) in &self.pool_capacities {
            let required = extent_by_pool.get(pool).copied().unwrap_or(0);
            if required > *cap { infeasible.push(format!("pool '{}' requires {} bytes but capacity is {} bytes (exceeds by {})", pool, required, cap, required-cap)); }
        }
        let mut fragmentation_by_pool = BTreeMap::new();
        for (pool, planned) in &extent_by_pool {
            let live_peak = peak_by_pool.get(pool).copied().unwrap_or(0);
            fragmentation_by_pool.insert(pool.clone(), planned.saturating_sub(live_peak));
        }
        placements.sort_by(|a,b| a.allocation_id.cmp(&b.allocation_id));
        Ok(Report { report_version: REPORT_VERSION, workload_id: self.id.clone(), baseline_peak_bytes, planned_peak_bytes,
            estimated_savings_bytes: baseline_peak_bytes.saturating_sub(planned_peak_bytes), peak_by_pool,
            fragmentation_by_pool, placements, infeasible })
    }

    fn allocation(&self, id: &str) -> Option<&Allocation> { self.allocations.iter().find(|a| a.id == id) }
}

#[derive(Debug)]
struct Slot { pool: String, offset: u64, size: u64, members: Vec<String> }
fn sorted_pair(a: &str, b: &str) -> (String, String) { if a < b { (a.into(), b.into()) } else { (b.into(), a.into()) } }
fn lifetimes_overlap(a: &Allocation, b: &Allocation) -> bool { a.start < b.end && b.start < a.end }
fn align_up(value: u64, alignment: u64) -> Result<u64, String> {
    value.checked_add(alignment - 1).map(|v| v & !(alignment - 1)).ok_or_else(|| "aligned offset overflows u64".into())
}
