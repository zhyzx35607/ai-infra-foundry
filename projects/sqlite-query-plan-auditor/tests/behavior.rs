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
