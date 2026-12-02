use numa_affinity_planner::{plan, Input};

fn fixture(strategy: &str) -> Input {
    serde_json::from_str(&format!(r#"{{
      "schema_version":1,"strategy":"{strategy}","remote_memory_penalty":2,
      "topology":{{"nodes":[{{"id":0,"memory_bytes":1000,"cpus":[0,1]}},{{"id":1,"memory_bytes":1000,"cpus":[4]}},{{"id":2,"memory_bytes":1000,"cpus":[]}}]}},
      "workers":[
        {{"id":"a","weight":5,"memory_bytes":100,"preferred_node":0}},
        {{"id":"b","weight":3,"memory_bytes":20,"preferred_node":1,"pinned_cpu":0}},
        {{"id":"c","weight":2,"memory_bytes":10,"preferred_node":0}}
      ]}}"#)).unwrap()
}
#[test]
fn locality_placement_reports_fixture_costs_and_is_deterministic() {
    let input = fixture("locality_first");
    let first = plan(&input).unwrap();
    let second = plan(&input).unwrap();
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(&second).unwrap()
    );
    assert_eq!(first.cross_node_memory_bytes, 20);
    assert_eq!(first.cross_node_memory_penalty, 40);
    assert_eq!(
        first.node_loads.iter().map(|n| n.load).collect::<Vec<_>>(),
        vec![10, 0, 0]
    );
    assert_eq!(first.load_imbalance, 10);
    assert_eq!(first.assignments.len(), 3);
}
#[test]
fn balanced_strategy_handles_uneven_topology_and_empty_node() {
    let result = plan(&fixture("balanced_load")).unwrap();
    assert_eq!(result.assignments.len(), 3);
    assert_eq!(result.node_loads.len(), 3);
    assert!(result.assignments.iter().all(|a| a.node < 2));
}
#[test]
fn conflicting_pins_are_reported_and_ties_are_stable() {
    let mut input = fixture("balanced_load");
    input.workers.truncate(2);
    for worker in &mut input.workers {
        worker.pinned_cpu = Some(0);
        worker.isolated = true;
    }
    let result = plan(&input).unwrap();
    assert!(result
        .unsatisfied_constraints
        .iter()
        .any(|s| s.contains("isolation")));
    assert!(result.assignments.iter().all(|a| a.cpu == 0));
    let tie=serde_json::from_str::<Input>(r#"{"schema_version":1,"strategy":"balanced_load","topology":{"nodes":[{"id":0,"memory_bytes":10,"cpus":[1,0]}]},"workers":[{"id":"z","weight":1,"memory_bytes":0},{"id":"a","weight":1,"memory_bytes":0}]}"#).unwrap();
    let plan = plan(&tie).unwrap();
    assert_eq!(plan.assignments[0].cpu, 0);
}
