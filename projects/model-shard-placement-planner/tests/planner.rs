use model_shard_placement_planner::{compare, Input};

fn fixture(name: &str) -> Input {
    serde_json::from_str(&std::fs::read_to_string(format!("fixtures/{name}.json")).unwrap())
        .unwrap()
}

#[test]
fn strategies_are_stable_and_obey_memory() {
    let input = fixture("feasible");
    let first = compare(&input).unwrap();
    let second = compare(&input).unwrap();
    assert_eq!(first, second);
    for result in first.strategies {
        assert!(result.feasible, "{:?}", result.diagnostics);
        assert_eq!(result.placements.len(), input.shards.len());
        assert!(result
            .devices
            .iter()
            .all(|d| d.used_bytes <= d.available_bytes));
    }
}

#[test]
fn infeasible_replicas_have_actionable_capacity_diagnostic() {
    let result = compare(&fixture("infeasible")).unwrap();
    assert!(result.strategies.iter().all(|s| !s.feasible));
    assert!(result
        .strategies
        .iter()
        .flat_map(|s| &s.diagnostics)
        .any(|d| d.kind == "capacity" && d.message.contains("weights")));
}

#[test]
fn rejects_replication_overflow_and_duplicate_device_ids() {
    let mut input = fixture("feasible");
    input.shards[0].size_bytes = 1_u64 << 60;
    input.shards[0].replicas = 2;
    assert!(compare(&input)
        .unwrap_err()
        .0
        .contains("total replicated size exceeds"));
    let mut input = fixture("feasible");
    input.devices[1].id = input.devices[0].id.clone();
    assert!(compare(&input).unwrap_err().0.contains("duplicate device"));
}

#[test]
fn disconnected_replicas_report_topology_constraint() {
    let mut input = fixture("feasible");
    input.links.clear();
    input.shards[0].replicas = 2;
    input.constraints.connected_replicas = true;
    let result = compare(&input).unwrap();
    assert!(result.strategies.iter().all(|s| !s.feasible));
    assert!(result
        .strategies
        .iter()
        .flat_map(|s| &s.diagnostics)
        .any(|d| d.kind == "topology" && d.message.contains("connected-replica")));
}
