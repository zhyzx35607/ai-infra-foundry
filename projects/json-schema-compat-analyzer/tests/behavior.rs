use json_schema_compat_analyzer::{compare, Classification, Direction, Schema};
use serde_json::Value;

fn schema(text: &str) -> Schema {
    Schema::parse(&serde_json::from_str::<Value>(text).unwrap()).unwrap()
}

#[test]
fn fixtures_classify_type_required_enum_and_numeric_changes_by_direction() {
    let old = schema(include_str!("../fixtures/old.json"));
    let new = schema(include_str!("../fixtures/new.json"));
    let request = compare(&old, &new, Direction::Request);
    let response = compare(&old, &new, Direction::Response);

    assert!(request
        .findings
        .iter()
        .any(|f| f.path == "$/required/active" && f.classification == Classification::Breaking));
    assert!(request
        .findings
        .iter()
        .any(|f| f.path == "$/properties/id/type"
            && f.classification == Classification::Indeterminate));
    assert!(request
        .findings
        .iter()
        .any(|f| f.path == "$/properties/count/minimum"
            && f.classification == Classification::Breaking));
    assert!(request.findings.iter().any(
        |f| f.path == "$/properties/state/enum" && f.classification == Classification::Breaking
    ));
    assert!(response
        .findings
        .iter()
        .any(|f| f.classification == Classification::Narrowing));
}

#[test]
fn unsupported_references_are_diagnostic_and_make_the_result_indeterminate() {
    let old = schema(include_str!("../fixtures/old-unsupported-ref.json"));
    let new = schema(include_str!("../fixtures/new-unsupported-ref.json"));
    assert!(old.diagnostics.iter().any(|d| d.keyword == "$ref"));
    let result = compare(&old, &new, Direction::Request);
    assert!(result
        .findings
        .iter()
        .any(|f| f.path == "$/properties/payload"
            && f.classification == Classification::Indeterminate));
}

#[test]
fn depth_limit_rejects_pathologically_nested_schemas() {
    let nested = format!(
        "{}{}{}",
        "{\"properties\":{\"x\":".repeat(34),
        "{\"type\":\"string\"}",
        "}}".repeat(34)
    );
    let value: Value = serde_json::from_str(&nested).unwrap();
    assert!(Schema::parse(&value).unwrap_err().contains("maximum depth"));
}
