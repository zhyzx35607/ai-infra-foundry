use gpu_memory_map::{Allocation, Workload};
use std::collections::BTreeMap;

fn workload(allocations: Vec<Allocation>) -> Workload {
    Workload { schema_version: 1, id: "case".into(), allocations, non_aliasing: Vec::new(), pool_capacities: BTreeMap::new() }
}
fn allocation(id: &str, size_bytes: u64, start: u64, end: u64) -> Allocation {
    Allocation { id: id.into(), size_bytes, start, end, alignment: 1, pool: "device".into() }
}

#[test]
fn exact_peak_and_reuse_match_reference_case() {
    let w = workload(vec![allocation("a", 10, 0, 2), allocation("b", 7, 2, 4), allocation("c", 5, 1, 3)]);
    let report = w.analyze().unwrap();
    assert_eq!(report.peak_by_pool["device"], 15);
    assert_eq!(report.baseline_peak_bytes, 15);
    assert_eq!(report.planned_peak_bytes, 15);
    assert_eq!(report.estimated_savings_bytes, 0);
    assert_eq!(report.placements.iter().find(|p| p.allocation_id == "a").unwrap().offset_bytes,
               report.placements.iter().find(|p| p.allocation_id == "b").unwrap().offset_bytes);
}

#[test]
fn fixture_output_is_deterministic() {
    let line = include_str!("../fixtures/synthetic.jsonl").trim();
    let w: Workload = serde_json::from_str(line).unwrap();
    assert_eq!(w.analyze().unwrap(), w.analyze().unwrap());
}

#[test]
fn rejects_overflow_and_invalid_lifetime() {
    let mut overflow = workload(vec![allocation("huge", u64::MAX, 0, 1)]);
    overflow.allocations[0].alignment = 2;
    assert!(overflow.validate().unwrap_err().contains("overflows"));
    let invalid = workload(vec![allocation("bad", 1, 4, 4)]);
    assert!(invalid.validate().unwrap_err().contains("invalid lifetime"));
}

#[test]
fn explicit_non_aliasing_changes_slot_compatibility() {
    let mut w = workload(vec![allocation("first", 8, 0, 1), allocation("second", 8, 1, 2)]);
    w.non_aliasing.push(["first".into(), "second".into()]);
    let report = w.analyze().unwrap();
    let first = report.placements.iter().find(|p| p.allocation_id == "first").unwrap();
    let second = report.placements.iter().find(|p| p.allocation_id == "second").unwrap();
    assert_ne!(first.slot_id, second.slot_id);
}

#[test]
fn reusable_schedule_reports_savings() {
    let report = workload(vec![allocation("first", 8, 0, 1), allocation("second", 8, 1, 2)]).analyze().unwrap();
    assert_eq!(report.baseline_peak_bytes, 8);
    assert_eq!(report.planned_peak_bytes, 8);
    assert_eq!(report.estimated_savings_bytes, 0);
    assert_eq!(report.placements[0].offset_bytes, report.placements[1].offset_bytes);
}
