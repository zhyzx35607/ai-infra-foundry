use model_shard_placement_planner::{compare, Comparison, Input};

fn fixture(name: &str) -> Input {
    serde_json::from_str(&std::fs::read_to_string(format!("fixtures/{name}.json")).unwrap())
        .unwrap()
}

#[test]
fn seeded_strategies_are_stable_and_report_bounded_resources() {
    let input = fixture("feasible");
    let first = compare(&input).unwrap();
    assert_eq!(first, compare(&input).unwrap());
    for result in first.strategies {
        assert!(result.feasible, "{:?}", result.diagnostics);
        assert!(result.search_complete);
        assert_eq!(result.placements.len(), input.shards.len());
        assert!(result
            .devices
            .iter()
            .all(|device| device.used_bytes + device.headroom_bytes == device.available_bytes));
        assert!(result.links.iter().all(|link| {
            link.traffic_bytes_per_second <= link.bandwidth_bytes_per_second as u128
        }));
    }
}

#[test]
fn replicas_require_and_report_distinct_failure_domains() {
    let mut input = fixture("feasible");
    input.shards[0].replicas = 2;
    input.shards[0].min_failure_domains = 2;
    let result = compare(&input).unwrap();
    for strategy in result.strategies {
        assert!(strategy.feasible, "{:?}", strategy.diagnostics);
        let coverage = strategy
            .failure_domain_coverage
            .iter()
            .find(|coverage| coverage.shard == "embedding")
            .unwrap();
        assert_eq!(coverage.required_failure_domains, 2);
        assert_eq!(coverage.covered_failure_domains.len(), 2);
        assert_eq!(coverage.tolerated_domain_failures, 0);
    }
}

#[test]
fn infeasible_domain_and_bandwidth_constraints_are_explained() {
    let mut domain_input = fixture("feasible");
    for device in &mut domain_input.devices {
        device.failure_domain = Some("one-rack".into());
    }
    domain_input.shards[0].replicas = 2;
    domain_input.shards[0].min_failure_domains = 2;
    let domain_result = compare(&domain_input).unwrap();
    assert!(domain_result
        .strategies
        .iter()
        .all(|strategy| !strategy.feasible));
    assert!(domain_result
        .strategies
        .iter()
        .flat_map(|strategy| &strategy.diagnostics)
        .any(|diagnostic| diagnostic.kind == "failure_domain"));

    let mut bandwidth_input = fixture("feasible");
    bandwidth_input.devices.truncate(2);
    bandwidth_input.links.truncate(1);
    bandwidth_input.links[0].bandwidth_bytes_per_second = 50;
    bandwidth_input.shards.truncate(2);
    bandwidth_input.shards[0].size_bytes = 60;
    bandwidth_input.shards[0].communicate_bytes_per_second = 100;
    bandwidth_input.shards[1].size_bytes = 60;
    bandwidth_input.shards[1].communicate_bytes_per_second = 100;
    let bandwidth_result = compare(&bandwidth_input).unwrap();
    assert!(bandwidth_result
        .strategies
        .iter()
        .all(|strategy| !strategy.feasible));
    assert!(bandwidth_result
        .strategies
        .iter()
        .flat_map(|strategy| &strategy.diagnostics)
        .any(|diagnostic| diagnostic.kind == "bandwidth"));
}

#[test]
fn search_limit_is_reported_as_unresolved_and_inputs_are_validated() {
    let mut input = fixture("feasible");
    input.constraints.max_search_nodes = Some(1);
    let result = compare(&input).unwrap();
    assert!(result.strategies.iter().all(|strategy| {
        !strategy.feasible
            && !strategy.search_complete
            && strategy.search_nodes == 1
            && strategy
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == "search_limit")
    }));

    let mut input = fixture("feasible");
    input.shards[0].min_failure_domains = 2;
    assert!(compare(&input)
        .unwrap_err()
        .0
        .contains("min_failure_domains"));
    let mut input = fixture("feasible");
    input.constraints.max_search_nodes = Some(0);
    assert!(compare(&input).unwrap_err().0.contains("max_search_nodes"));

    let mut input = fixture("feasible");
    input.constraints.communication_cost.latency_cost_weight = 1_u64 << 60;
    for link in &mut input.links {
        link.latency_micros = 1_u64 << 60;
    }
    for shard in &mut input.shards {
        shard.communicate_bytes_per_second = 1_u64 << 60;
    }
    assert!(compare(&input)
        .unwrap_err()
        .0
        .contains("maximum estimated communication cost"));
}

#[test]
fn infeasible_fixture_and_overflow_validation_are_actionable() {
    let result = compare(&fixture("infeasible")).unwrap();
    assert!(result.strategies.iter().all(|strategy| !strategy.feasible));
    assert!(result
        .strategies
        .iter()
        .flat_map(|strategy| &strategy.diagnostics)
        .any(|diagnostic| diagnostic.kind == "capacity" && diagnostic.message.contains("weights")));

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
fn disconnected_replica_sets_report_topology_constraint() {
    let mut input = fixture("feasible");
    input.links.clear();
    input.shards[0].replicas = 2;
    input.constraints.connected_replicas = true;
    let result = compare(&input).unwrap();
    assert!(result.strategies.iter().all(|strategy| !strategy.feasible));
    assert!(result
        .strategies
        .iter()
        .flat_map(|strategy| &strategy.diagnostics)
        .any(|diagnostic| diagnostic.kind == "topology"));
}

#[test]
fn json_output_preserves_large_traffic_and_cost_values() {
    let shards = (0..1024)
        .map(|index| {
            let device = if index < 512 { "node-a" } else { "node-b" };
            serde_json::json!({
                "id": format!("shard-{index:04}"),
                "size_bytes": 1,
                "communicate_bytes_per_second": 1_u64 << 60,
                "allowed_devices": [device]
            })
        })
        .collect::<Vec<_>>();
    let input: Input = serde_json::from_value(serde_json::json!({
        "devices": [
            {"id": "node-a", "memory_bytes": 1_u64 << 60},
            {"id": "node-b", "memory_bytes": 1_u64 << 60}
        ],
        "links": [{
            "a": "node-a",
            "b": "node-b",
            "bandwidth_bytes_per_second": 1
        }],
        "shards": shards,
        "constraints": {"enforce_link_bandwidth": false}
    }))
    .unwrap();

    let result = compare(&input).unwrap();
    let first = &result.strategies[0];
    assert!(first.estimated_inter_node_traffic_bytes_per_second > u64::MAX as u128);
    assert!(first.estimated_communication_cost > u64::MAX as u128);
    let serialized = serde_json::to_string(&result).unwrap();
    let decoded: Comparison = serde_json::from_str(&serialized).unwrap();
    assert_eq!(decoded, result);
}
