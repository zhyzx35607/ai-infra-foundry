use schema_diff_engine::{compare, stable_json, Schema};

fn schema(text: &str) -> Schema {
    Schema::parse_str(text).unwrap()
}

#[test]
fn optional_addition_is_backward_compatible_and_stable() {
    let old =
        schema(r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}"#);
    let new = schema(
        r#"{"type":"object","properties":{"id":{"type":"string"},"tag":{"type":"string"}},"required":["id"]}"#,
    );
    let report = compare(&old, &new).unwrap();
    assert!(report.compatible_backward);
    assert!(stable_json(&report).unwrap().contains("field_added"));
    assert_eq!(stable_json(&report).unwrap(), stable_json(&report).unwrap());
}

#[test]
fn required_and_enum_removals_are_reported_as_breaking_and_lossy() {
    let old = schema(
        r#"{"type":"object","properties":{"state":{"enum":["ready","done"]}},"required":["state"]}"#,
    );
    let new =
        schema(r#"{"type":"object","properties":{"state":{"enum":["ready"]}},"required":[]}"#);
    let report = compare(&old, &new).unwrap();
    assert!(!report.compatible_forward);
    assert!(report.changes.iter().any(|c| c.kind == "required_removed"));
    assert!(report
        .migration
        .iter()
        .any(|s| s.lossy && s.operation == "map_enum_value"));
}

#[test]
fn nested_ref_cycle_has_actionable_diagnostic() {
    let cyclic = schema(
        r##"{"$defs":{"A":{"$ref":"#/$defs/B"},"B":{"$ref":"#/$defs/A"}},"$ref":"#/$defs/A"}"##,
    );
    let error = cyclic.resolve_refs().unwrap_err();
    assert!(error[0].message.contains("cyclic $ref"));
}

#[test]
fn nested_ref_is_resolved_before_analysis() {
    let old = schema(
        r##"{"$defs":{"Entry":{"type":"object","properties":{"x":{"type":"integer"}}}},"type":"object","properties":{"item":{"$ref":"#/$defs/Entry"}}}"##,
    );
    let new = schema(
        r##"{"$defs":{"Entry":{"type":"object","properties":{"x":{"type":"integer"},"y":{"type":"string"}}}},"type":"object","properties":{"item":{"$ref":"#/$defs/Entry"}}}"##,
    );
    assert!(compare(&old, &new).unwrap().compatible_backward);
}
