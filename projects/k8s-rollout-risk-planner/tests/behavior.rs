use k8s_rollout_risk_planner::{compare, simulate, Deployment, Input};

#[test]
fn json_defaults_and_invalid_configurations() {
    let defaults: Deployment = serde_json::from_str("{}").unwrap();
    assert_eq!(defaults.replicas, 3);
    assert_eq!(defaults.max_surge, 1);
    assert_eq!(defaults.max_unavailable, 0);
    assert_eq!(defaults.readiness_seconds, 10);
    assert_eq!(defaults.termination_grace_seconds, 30);
    assert_eq!(defaults.capacity, None);

    let invalid: Deployment =
        serde_json::from_str(r#"{"replicas":0,"max_surge":0,"max_unavailable":0,"capacity":1}"#)
            .unwrap();
    let diagnostics = invalid.validate().unwrap_err();
    assert!(diagnostics.iter().any(|d| d.field == "replicas"));
    assert!(diagnostics.iter().any(|d| d.field == "strategy"));
    let undersized: Deployment = serde_json::from_str(r#"{"capacity":2}"#).unwrap();
    assert!(undersized
        .validate()
        .unwrap_err()
        .iter()
        .any(|d| d.field == "capacity"));
    assert!(serde_json::from_str::<Deployment>(r#"{"unknown":1}"#).is_err());
}

#[test]
fn readiness_and_termination_events_update_availability_and_peak() {
    let report = simulate(&Deployment {
        replicas: 2,
        max_surge: 1,
        max_unavailable: 0,
        readiness_seconds: 5,
        termination_grace_seconds: 2,
        capacity: None,
    })
    .unwrap();

    assert_eq!(report.steps[1].event, "schedule_or_terminate");
    assert_eq!(report.steps[1].available_replicas, 2);
    let ready = report
        .steps
        .iter()
        .find(|step| step.event == "replacement_ready")
        .unwrap();
    let terminated = report
        .steps
        .iter()
        .find(|step| step.event == "old_replica_terminated")
        .unwrap();
    assert_eq!((ready.time_seconds, ready.available_replicas), (5, 3));
    assert_eq!(terminated.time_seconds, 7);
    assert_eq!(report.peak_replicas, 3);
    assert_eq!(report.min_available, 2);
    assert_eq!(report.duration_seconds, 14);
    assert!(report
        .steps
        .iter()
        .any(|step| step.bottleneck == "readiness"));
    assert!(report
        .steps
        .iter()
        .any(|step| step.bottleneck == "termination_grace"));
}

#[test]
fn json_scenario_comparison_is_deterministic() {
    let input: Input = serde_json::from_str(
        r#"{"scenarios":[{"name":"fast","replicas":2,"readiness_seconds":1,"termination_grace_seconds":1},{"name":"slow","replicas":2,"readiness_seconds":2,"termination_grace_seconds":1}]}"#,
    )
    .unwrap();
    let first = serde_json::to_string(&compare(input.clone()).unwrap()).unwrap();
    let second = serde_json::to_string(&compare(input).unwrap()).unwrap();
    assert_eq!(first, second);
    let reports: Vec<serde_json::Value> = serde_json::from_str(&first).unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0]["duration_seconds"], 4);
    assert_eq!(reports[1]["duration_seconds"], 6);
}
