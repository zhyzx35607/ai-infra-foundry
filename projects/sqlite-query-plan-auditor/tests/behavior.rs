use serde_json::to_string;
use sqlite_query_plan_auditor::{compare_inputs, parse_plan, Operation};

#[test]
fn identifies_index_loss_and_preserved_improvement() {
    let before = include_str!("../fixtures/before-scan.json");
    let after = include_str!("../fixtures/after-index.json");
    let audit = compare_inputs(before, after).unwrap();
    assert_eq!(audit.findings[0].kind, "index_search_added");
    assert!(audit
        .findings
        .iter()
        .any(|f| f.kind == "temporary_sort_removed"));
    let reverse = compare_inputs(after, before).unwrap();
    assert!(reverse.findings.iter().any(|f| f.kind == "index_loss"));
}

#[test]
fn normalizes_text_and_json_and_classifies_nodes() {
    let a = parse_plan(include_str!("../fixtures/equivalent-a.json")).unwrap();
    let b = parse_plan(include_str!("../fixtures/equivalent-b.txt")).unwrap();
    assert_eq!(a.nodes[0].detail, b.nodes[0].detail);
    assert!(a.nodes[0].operations.contains(&Operation::IndexSearch));
}

#[test]
fn rejects_oversized_plan_and_malformed_rows() {
    assert!(parse_plan(&"x".repeat(1_048_577)).is_err());
    assert!(parse_plan("[[1,0,0]]").is_err());
}

#[test]
fn finds_table_specific_index_loss_even_when_other_access_improves() {
    let before = include_str!("../fixtures/before-index.json");
    let after = include_str!("../fixtures/after-scan.json");
    let audit = compare_inputs(before, after).unwrap();
    let loss = audit
        .findings
        .iter()
        .find(|finding| finding.kind == "index_loss")
        .unwrap();
    assert_eq!(loss.severity, "high");
    assert!(loss.evidence.contains("orders"));
    assert!(audit
        .findings
        .iter()
        .any(|finding| finding.kind == "index_search_added"));
}

#[test]
fn parses_tree_text_and_reports_materialization_with_stable_parent_ids() {
    let text = "QUERY PLAN\n|--MATERIALIZE recent\n|  `--SEARCH orders USING COVERING INDEX idx_orders (customer_id=?)\n`--USE TEMP B-TREE FOR ORDER BY\n";
    let plan = parse_plan(text).unwrap();
    assert_eq!(plan.nodes[1].parent, plan.nodes[0].id);
    assert!(plan.nodes[0]
        .operations
        .contains(&Operation::Materialization));
    assert!(plan.nodes[1].operations.contains(&Operation::CoveringIndex));

    let before = "[]";
    let audit = compare_inputs(before, text).unwrap();
    assert!(audit
        .findings
        .iter()
        .any(|finding| finding.kind == "materialization_added"));
    assert!(audit
        .findings
        .iter()
        .any(|finding| finding.kind == "temporary_sort_added"));
    assert_eq!(
        to_string(&audit).unwrap(),
        to_string(&compare_inputs(before, text).unwrap()).unwrap()
    );
}

#[test]
fn normalizes_sqlite_ids_and_accepts_object_rows() {
    let first = r#"{"query_plan":[{"id":2,"parent":0,"notused":0,"detail":"SEARCH t USING INDEX i (id=?)"}]}"#;
    let second = r#"{"rows":[{"id":41,"parent":0,"notused":9,"detail":"  SEARCH   t USING INDEX i (id=?)  "}]}"#;
    assert_eq!(parse_plan(first).unwrap(), parse_plan(second).unwrap());
}
