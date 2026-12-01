use tensor_collective_planner::{plan, schema::Input};

#[test]
fn synthetic_sweep_selects_algorithms_and_reports_disconnection() {
    let input: Input = serde_json::from_str(include_str!("../fixtures/synthetic.json")).unwrap();
    let report = plan(&input);
    let chosen: Vec<_> = report
        .operations
        .iter()
        .map(|op| op.selected.as_deref())
        .collect();
    assert_eq!(
        chosen,
        [Some("tree"), Some("ring"), Some("ring"), Some("ring"), None]
    );
    let disconnected = report.operations.last().unwrap();
    assert!(disconnected.diagnostics[0].contains("no feasible collective route"));
    assert!(disconnected
        .candidates
        .iter()
        .all(|candidate| !candidate.feasible));
}
