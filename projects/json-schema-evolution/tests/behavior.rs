use json_schema_evolution::{compare, parse_schema};

#[test]
fn fixture_classification_is_directional_and_has_actionable_paths() {
    let old = parse_schema(include_str!("../fixtures/old.json")).unwrap();
    let additive = parse_schema(include_str!("../fixtures/new-compatible.json")).unwrap();
    let report = compare(&old, &additive);
    assert!(report.backward_compatible && report.forward_compatible);
    let breaking = parse_schema(include_str!("../fixtures/new-breaking.json")).unwrap();
    let report = compare(&old, &breaking);
    assert!(!report.backward_compatible);
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.path == "/id" && d.code == "TYPE_NARROWED"));
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "ENUM_VALUE_REMOVED" && d.schema_path.ends_with("/enum")));
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "REQUIRED_FIELD_ADDED"
            && d.direction == json_schema_evolution::Direction::Forward));
}

#[test]
fn local_references_resolve_with_pointer_escaping_and_cycles_fail() {
    let schema = parse_schema(r##"{"$defs":{"a/b":{"type":"string"}},"type":"object","properties":{"x":{"$ref":"#/$defs/a~1b"}}}"##).unwrap();
    let same = parse_schema(r##"{"type":"object","properties":{"x":{"type":"string"}}}"##).unwrap();
    assert!(compare(&schema, &same).backward_compatible);
    assert!(parse_schema(r##"{"$defs":{"x":{"$ref":"#/$defs/x"}},"$ref":"#/$defs/x"}"##).is_err());
}

#[test]
fn tighter_constraints_and_external_refs_are_reported() {
    let old =
        parse_schema(r#"{"type":"object","properties":{"n":{"type":"integer","maximum":10}}}"#)
            .unwrap();
    let new =
        parse_schema(r#"{"type":"object","properties":{"n":{"type":"integer","maximum":5}}}"#)
            .unwrap();
    let report = compare(&old, &new);
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "UPPER_BOUND_LOWERED" && d.path == "/n"));
    assert!(parse_schema(r#"{"$ref":"https://example.com/schema.json"}"#).is_err());
}
