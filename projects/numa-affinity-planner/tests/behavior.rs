use numa_affinity_planner::{plan, Input};

fn fixture(strategy: &str) -> Input {
    serde_json::from_str(&format!(r#"{{"schema_version":1,"strategy":"{strategy}","remote_memory_penalty":2,"topology":{{"sockets":[{{"id":0,"nodes":[{{"id":0,"reserved_cores":[2],"cores":[{{"id":0,"threads":[0,4]}},{{"id":1,"threads":[1,5]}},{{"id":2,"threads":[2,6]}}]}},{{"id":1,"cores":[{{"id":0,"threads":[8]}},{{"id":1,"threads":[9]}}]}}]}},{{"id":1,"nodes":[{{"id":2,"cores":[{{"id":0,"threads":[16]}}]}}]}}]}},"workers":[{{"id":"a","weight":5,"memory_bytes":100,"preferred_node":0}},{{"id":"b","weight":3,"memory_bytes":20,"preferred_node":1,"allowed_cpus":[0]}},{{"id":"c","weight":2,"memory_bytes":10,"preferred_node":0}}]}}"#)).unwrap()
}
#[test]
fn locality_placement_reports_fixture_costs_and_is_deterministic() {
    let input = fixture("locality_weighted");
    let first = plan(&input).unwrap();
    let second = plan(&input).unwrap();
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(&second).unwrap()
    );
    assert_eq!(first.costs.remote_memory_bytes, 20);
    assert_eq!(first.costs.remote_memory_cost, 40);
    assert_eq!(first.assignments.len(), 3);
}
#[test]
fn balanced_strategy_handles_uneven_topology_and_empty_node() {
    let result = plan(&fixture("spread")).unwrap();
    assert_eq!(result.assignments.len(), 3);
    assert!(result.assignments.iter().all(|a| a.node < 3));
}
#[test]
fn conflicting_pins_are_reported_and_ties_are_stable() {
    let mut input = fixture("compact");
    input.workers.truncate(2);
    for worker in &mut input.workers {
        worker.allowed_cpus = Some(vec![2]);
    }
    let result = plan(&input).unwrap();
    assert!(result
        .unsatisfied_constraints
        .iter()
        .any(|s| s.contains("reserved")));
    assert!(result.assignments.iter().all(|a| a.cpu == 2));
    assert_eq!(result.costs.reserved_core_violations, 2);
    assert!(result.costs.sibling_contention_cost > 0);
    let tie=serde_json::from_str::<Input>(r#"{"schema_version":1,"strategy":"spread","topology":{"sockets":[{"id":0,"nodes":[{"id":0,"cores":[{"id":0,"threads":[0,1]}]}]}]},"workers":[{"id":"z"},{"id":"a"}]}"#).unwrap();
    let plan = plan(&tie).unwrap();
    assert_eq!(
        plan.assignments.iter().map(|a| a.cpu).collect::<Vec<_>>(),
        vec![0, 1]
    );
}

#[test]
fn strategies_are_repeatable_and_report_distinct_tradeoffs() {
    let mut workload = fixture("compact");
    for worker in &mut workload.workers {
        worker.allowed_cpus = None;
    }
    for id in ["d", "e", "f"] {
        workload.workers.push(numa_affinity_planner::Worker {
            id: id.into(),
            weight: 1,
            memory_bytes: 0,
            preferred_node: None,
            allowed_cpus: None,
        });
    }
    let compact = plan(&workload).unwrap();
    workload.strategy = numa_affinity_planner::Strategy::Spread;
    let spread = plan(&workload).unwrap();
    workload.strategy = numa_affinity_planner::Strategy::LocalityWeighted;
    let weighted = plan(&workload).unwrap();
    assert_ne!(
        compact
            .assignments
            .iter()
            .map(|a| a.node)
            .collect::<Vec<_>>(),
        spread
            .assignments
            .iter()
            .map(|a| a.node)
            .collect::<Vec<_>>()
    );
    assert_eq!(weighted.costs.remote_memory_bytes, 0);
}
