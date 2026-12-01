use otel_semconv_diff::{compare, parse, Rules, Severity};
#[test]
fn detects_normalized_types_alias_renames_removals_and_additions() {
    let old = parse(include_str!("../fixtures/v1.json")).unwrap();
    let new = parse(include_str!("../fixtures/v2-compatible.json")).unwrap();
    let report = compare(&old, &new, &Rules::default()).unwrap();
    assert!(report.compatible);
    assert!(report.changes.iter().any(|c| c.classification == "renamed"
        && c.migration.as_deref() == Some("http.method -> http.request.method")));
    assert!(report
        .changes
        .iter()
        .any(|c| c.classification == "added" && c.id == "http.response.size"));
    let breaking = parse(include_str!("../fixtures/v2-breaking.json")).unwrap();
    let report = compare(&old, &breaking, &Rules::default()).unwrap();
    assert!(!report.compatible);
    assert!(report
        .changes
        .iter()
        .any(|c| c.classification == "type_changed"));
    assert!(report.changes.iter().any(|c| c.classification == "removed"));
}
#[test]
fn rules_can_downgrade_removals() {
    let old = parse(include_str!("../fixtures/v1.json")).unwrap();
    let new = parse(include_str!("../fixtures/v2-breaking.json")).unwrap();
    let rules = Rules {
        removed: Severity::Warning,
        renamed: Severity::Warning,
        type_changed: Severity::Warning,
        ..Rules::default()
    };
    assert!(compare(&old, &new, &rules).unwrap().compatible);
}
#[test]
fn rejects_duplicate_stable_ids() {
    let input = r#"{"schema_version":1,"release":"x","conventions":[{"id":"a","name":"a","kind":"attribute","type":"string"},{"id":"a","name":"b","kind":"attribute","type":"string"}]}"#;
    assert!(parse(input).is_err());
}
