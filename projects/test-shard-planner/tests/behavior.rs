use std::collections::BTreeMap;
use test_shard_planner::{HistoricalDurations, Inventory, PlanRequest, PlannerConfig, TestCase};

fn request(tests: Vec<TestCase>, durations: &[(&str, u64)], shards: usize) -> PlanRequest {
    PlanRequest {
        version: 1,
        inventory: Inventory { tests },
        history: HistoricalDurations {
            durations_ms: durations
                .iter()
                .map(|(id, duration)| ((*id).to_string(), *duration))
                .collect::<BTreeMap<_, _>>(),
        },
        config: PlannerConfig {
            shard_count: shards,
            fallback_duration_ms: 7,
            improvement_passes: 4,
        },
    }
}
fn test(id: &str, affinity: Option<&str>) -> TestCase {
    TestCase {
        id: id.into(),
        setup_key: None,
        setup_cost_ms: 0,
        affinity: affinity.map(str::to_string),
    }
}

#[test]
fn empty_inventory_is_valid_and_reports_idle_shards() {
    let report = request(Vec::new(), &[], 2).plan().unwrap();
    assert_eq!(report.makespan_ms, 0);
    assert_eq!(report.shards.len(), 2);
    assert!(report
        .diagnostics
        .iter()
        .any(|item| item == "empty_inventory"));
}

#[test]
fn fallback_affinity_and_tie_breaking_are_explicit_and_repeatable() {
    let req = request(
        vec![
            test("b", Some("pair")),
            test("a", Some("pair")),
            test("c", None),
        ],
        &[("b", 5)],
        2,
    );
    let first = req.plan().unwrap();
    let second = req.plan().unwrap();
    assert_eq!(first, second);
    let pair_shards: Vec<_> = first
        .shards
        .iter()
        .filter(|shard| {
            shard
                .assignments
                .iter()
                .any(|entry| entry.affinity.as_deref() == Some("pair"))
        })
        .collect();
    assert_eq!(pair_shards.len(), 1);
    assert!(pair_shards[0]
        .assignments
        .iter()
        .any(|entry| entry.test_id == "a" && entry.duration_ms == 7));
    assert!(first
        .diagnostics
        .iter()
        .any(|item| item.starts_with("missing_duration:a")));
}

#[test]
fn validates_duplicate_ids_and_setup_cost_conflicts() {
    assert!(request(vec![test("x", None), test("x", None)], &[], 1)
        .plan()
        .is_err());
    let mut a = test("a", None);
    a.setup_key = Some("db".into());
    a.setup_cost_ms = 3;
    let mut b = test("b", None);
    b.setup_key = Some("db".into());
    b.setup_cost_ms = 4;
    assert!(request(vec![a, b], &[], 2).plan().is_err());
}

#[test]
fn longest_processing_time_matches_or_beats_round_robin_on_seeded_skew() {
    let ids: Vec<String> = (0..100).map(|index| format!("case-{index:03}")).collect();
    let tests: Vec<_> = ids.iter().map(|id| test(id, None)).collect();
    let durations: Vec<_> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let duration = if index % 10 == 0 {
                500 + ((index * 73) % 500) as u64
            } else {
                1 + ((index * 17) % 25) as u64
            };
            (id.as_str(), duration)
        })
        .collect();
    let report = request(tests, &durations, 8).plan().unwrap();
    let mut round_robin = [0_u64; 8];
    for (index, (_, duration)) in durations.iter().enumerate() {
        round_robin[index % 8] += duration;
    }
    assert!(report.makespan_ms <= *round_robin.iter().max().unwrap());
}
