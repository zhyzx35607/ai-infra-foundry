use oci_compose_planner::Manifest;
use std::{collections::BTreeMap, fs, path::PathBuf};

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    fs::read_to_string(path).expect("fixture")
}

#[test]
fn detects_dependency_cycle_with_a_path() {
    let plan = Manifest::parse(&fixture("cycle.yaml"), &BTreeMap::new()).plan();
    assert!(!plan.valid);
    let cycle = plan
        .findings
        .iter()
        .find(|f| f.code == "dependency_cycle")
        .unwrap();
    assert!(cycle.message.contains("alpha -> beta -> gamma -> alpha"));
}

#[test]
fn validates_health_gate_and_orders_services() {
    let plan = Manifest::parse(&fixture("health-gate.yaml"), &BTreeMap::new()).plan();
    assert!(plan.valid, "{:?}", plan.findings);
    assert_eq!(
        plan.startup_batches
            .iter()
            .map(|b| b.iter().map(|s| s.service.as_str()).collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        vec![vec!["database"], vec!["api"], vec!["frontend"]]
    );
    assert!(plan.startup_batches[1][0]
        .readiness_gate
        .contains("health checks"));
    assert!(plan.startup_batches[0][0]
        .readiness_gate
        .contains("own healthcheck passes"));
    assert_eq!(plan.stop_order, vec!["frontend", "api", "database"]);
}

#[test]
fn diagnoses_missing_services_and_impossible_health_gates() {
    let missing = Manifest::parse(&fixture("unsatisfied.yaml"), &BTreeMap::new()).plan();
    assert!(!missing.valid);
    assert!(missing
        .findings
        .iter()
        .any(|finding| finding.code == "unsatisfied_dependency"));

    let impossible = Manifest::parse(
        "services:\n  api:\n    depends_on:\n      database:\n        condition: service_healthy\n  database:\n    image: postgres\n",
        &BTreeMap::new(),
    ).plan();
    assert!(!impossible.valid);
    assert!(impossible
        .findings
        .iter()
        .any(|finding| finding.code == "impossible_health_gate"));
}

#[test]
fn catches_missing_interpolation_and_emits_deterministic_parallel_batches() {
    let missing = Manifest::parse(&fixture("interpolation-error.yaml"), &BTreeMap::new()).plan();
    assert!(!missing.valid);
    assert!(missing
        .findings
        .iter()
        .any(|f| f.code == "missing_variable"));

    let source = fixture("deterministic.yaml");
    let first = Manifest::parse(&source, &BTreeMap::new()).plan();
    let second = Manifest::parse(&source, &BTreeMap::new()).plan();
    assert!(first.valid, "{:?}", first.findings);
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(&second).unwrap()
    );
    assert_eq!(
        second
            .startup_batches
            .iter()
            .map(|b| b.iter().map(|s| s.service.as_str()).collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        vec![vec!["cache", "db"], vec!["api", "worker"], vec!["web"]]
    );
}
