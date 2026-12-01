use parquet_schema_evolution::{compare, matrix, parse_schema, Remediation, Severity};

fn schema(version: &str, fields: &str) -> parquet_schema_evolution::Schema {
    parse_schema(&format!(r#"{{"version":"{version}","fields":{fields}}}"#)).unwrap()
}

#[test]
fn nested_addition_and_widening_are_deterministic_and_safe() {
    let old = schema(
        "v1",
        r#"[{"name":"record","id":1,"type":{"kind":"struct","fields":[{"name":"count","id":2,"type":{"kind":"primitive","name":"int32"}}]}}]"#,
    );
    let new = schema(
        "v2",
        r#"[{"name":"record","id":1,"type":{"kind":"struct","fields":[{"name":"count","id":2,"type":{"kind":"primitive","name":"int64"}},{"name":"label","id":3,"nullable":true,"type":{"kind":"primitive","name":"string"}}]}}]"#,
    );
    let first = compare(&old, &new);
    assert!(first.compatible);
    assert_eq!(first, compare(&old, &new));
    assert_eq!(
        first
            .findings
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        vec!["$.record.count", "$.record.label"]
    );
}

#[test]
fn narrowing_and_required_without_default_are_breaking() {
    let old = schema(
        "v1",
        r#"[{"name":"n","id":1,"nullable":true,"type":{"kind":"primitive","name":"int64"}}]"#,
    );
    let new = schema(
        "v2",
        r#"[{"name":"n","id":1,"type":{"kind":"primitive","name":"int32"}}]"#,
    );
    let report = compare(&old, &new);
    assert!(!report.compatible);
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "type_changed" && f.severity == Severity::Breaking));
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "nullability_tightened"
            && f.remediation == Remediation::PreserveNullability));
}

#[test]
fn identifier_reuse_and_matrix_output_are_stable() {
    let v1 = schema(
        "v1",
        r#"[{"name":"old","id":7,"type":{"kind":"primitive","name":"string"}}]"#,
    );
    let v2 = schema(
        "v2",
        r#"[{"name":"new","id":7,"type":{"kind":"primitive","name":"string"}}]"#,
    );
    let report = compare(&v1, &v2);
    assert!(!report.compatible);
    assert_eq!(report.findings[0].code, "identifier_reused");
    let matrix = matrix(&[v2, v1]);
    assert_eq!(matrix.versions, vec!["v1", "v2"]);
    assert_eq!(matrix.comparisons[0], report);
}

#[test]
fn duplicate_ids_and_invalid_defaults_are_rejected() {
    assert!(parse_schema(r#"{"version":"v","fields":[{"name":"a","id":1,"type":{"kind":"primitive","name":"int32"}},{"name":"b","id":1,"type":{"kind":"primitive","name":"int32"}}]}"#).is_err());
    assert!(parse_schema(r#"{"version":"v","fields":[{"name":"a","default":"wrong","type":{"kind":"primitive","name":"int32"}}]}"#).is_err());
}

#[test]
fn checked_in_fixtures_cover_requested_migration_cases() {
    let v1 = parse_schema(include_str!("../fixtures/v1.json")).unwrap();
    let v2 = parse_schema(include_str!("../fixtures/v2.json")).unwrap();
    let v3 = parse_schema(include_str!("../fixtures/v3.json")).unwrap();
    let reused = parse_schema(include_str!("../fixtures/id-reuse.json")).unwrap();
    let upgrade = compare(&v1, &v2);
    assert!(!upgrade.compatible);
    assert!(upgrade
        .findings
        .iter()
        .any(|f| f.code == "type_changed" && f.path == "$.event.count"));
    assert!(upgrade
        .findings
        .iter()
        .any(|f| f.code == "nullability_tightened" && f.path == "$.event.label"));
    assert!(compare(&v1, &v3).compatible);
    assert!(compare(&v1, &v3)
        .findings
        .iter()
        .any(|f| f.code == "field_added" && f.path == "$.event.source"));
    assert!(compare(&v3, &reused)
        .findings
        .iter()
        .any(|f| f.code == "identifier_reused"));
    let generated = matrix(&[v3, v1, v2]);
    assert_eq!(
        generated,
        matrix(&[
            parse_schema(include_str!("../fixtures/v2.json")).unwrap(),
            parse_schema(include_str!("../fixtures/v3.json")).unwrap(),
            parse_schema(include_str!("../fixtures/v1.json")).unwrap()
        ])
    );
    assert_eq!(generated.versions, vec!["v1", "v2", "v3"]);
}
