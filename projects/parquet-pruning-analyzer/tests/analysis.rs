use parquet_pruning_analyzer::{analyze, parse_snapshot, Predicate};

fn predicate(json: &str) -> Predicate {
    serde_json::from_str(json).unwrap()
}

#[test]
fn inclusive_bounds_null_counts_and_bad_statistics_are_conservative() {
    let snapshot = parse_snapshot(include_bytes!("../fixtures/metadata.json")).unwrap();
    let report = analyze(
        snapshot,
        &predicate(r#"{"op":"compare","column":"x","cmp":"ge","value":10}"#),
    )
    .unwrap();
    assert_eq!(report.selected_groups, vec![1, 3, 4]);
    assert_eq!(report.estimated_bytes_avoided, 4000);
    assert_eq!(report.row_groups[0].evidence[0].decision, "pruned");
    assert_eq!(report.row_groups[2].evidence[0].decision, "pruned");
    assert_eq!(report.row_groups[3].evidence[0].decision, "unknown");
    assert_eq!(report.row_groups[4].evidence[0].decision, "unknown");
}

#[test]
fn inclusive_comparison_keeps_matching_endpoint_and_null_predicates_use_counts() {
    let snapshot = parse_snapshot(
        br#"{"row_groups":[
      {"rows":2,"total_bytes":12,"columns":[{"column":"x","min":1,"max":5,"null_count":0}]},
      {"rows":2,"total_bytes":20,"columns":[{"column":"x","min":1,"max":5,"null_count":2}]},
      {"rows":2,"total_bytes":30,"columns":[{"column":"x"}]}
    ]}"#,
    )
    .unwrap();
    let eq = analyze(
        snapshot.clone(),
        &predicate(r#"{"op":"compare","column":"x","cmp":"eq","value":5}"#),
    )
    .unwrap();
    assert!(eq.row_groups[0].selected);
    let is_null = analyze(
        snapshot.clone(),
        &predicate(r#"{"op":"is_null","column":"x","negated":false}"#),
    )
    .unwrap();
    assert_eq!(
        is_null
            .row_groups
            .iter()
            .map(|g| g.selected)
            .collect::<Vec<_>>(),
        vec![false, true, true]
    );
    let not_null = analyze(
        snapshot,
        &predicate(r#"{"op":"is_null","column":"x","negated":true}"#),
    )
    .unwrap();
    assert_eq!(
        not_null
            .row_groups
            .iter()
            .map(|g| g.selected)
            .collect::<Vec<_>>(),
        vec![true, false, true]
    );
}

#[test]
fn conjunction_can_prune_if_any_term_proves_impossibility() {
    let snapshot = parse_snapshot(br#"{"row_groups":[{"rows":1,"total_bytes":8,"columns":[{"column":"x","min":0,"max":2},{"column":"y","min":5,"max":9}]}]}"#).unwrap();
    let pred = predicate(
        r#"{"op":"and","terms":[{"op":"compare","column":"x","cmp":"gt","value":1},{"op":"compare","column":"y","cmp":"lt","value":0}]}"#,
    );
    let report = analyze(snapshot, &pred).unwrap();
    assert!(!report.row_groups[0].selected);
}
