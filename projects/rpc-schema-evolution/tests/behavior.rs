use rpc_schema_evolution::{compare, parse, Policy, SeverityLevel};

fn report(old: &str, new: &str) -> rpc_schema_evolution::Report {
    compare(&parse(old, "old.rpc").unwrap(), &parse(new, "new.rpc").unwrap(), Policy::default())
}

#[test]
fn detects_wire_source_directional_and_requiredness_risks() {
    let old = r#"syntax="proto3"; message M { int32 value=1; string keep=2; }"#;
    let new = r#"syntax="proto3"; message M { string value=1; int32 added=3; }"#;
    let result = report(old, new);
    let wire = result.diagnostics.iter().find(|d| d.code == "FIELD_WIRE_TYPE_CHANGED").unwrap();
    assert_eq!(wire.risk, "wire");
    assert_eq!(wire.affects.len(), 2);
    assert_eq!(wire.candidate.as_ref().unwrap().line, 1);
    assert!(result.diagnostics.iter().any(|d| d.code == "FIELD_REMOVED_UNRESERVED"));
    assert!(result.diagnostics.iter().any(|d| d.code == "FIELD_ADDED" && d.affects == ["old_reader_new_writer"]));

    let required = report(
        r#"syntax="proto2"; message M { optional int32 x=1; }"#,
        r#"syntax="proto2"; message M { optional int32 x=1; required int32 y=2; }"#,
    );
    assert!(required.diagnostics.iter().any(|d| d.code == "REQUIRED_FIELD_ADDED"));
}

#[test]
fn malformed_input_is_source_located_and_severity_policy_is_selectable() {
    let error = parse("syntax=\"proto3\"; message M { int32 = 1; }", "broken.rpc").unwrap_err();
    assert!(error.contains("broken.rpc:1:"));

    let old = parse("syntax=\"proto3\"; message M { int32 x=1; }", "old").unwrap();
    let new = parse("syntax=\"proto3\"; message M { string x=1; }", "new").unwrap();
    let result = compare(&old, &new, Policy { breaking_severity: SeverityLevel::Warning, ..Policy::default() });
    assert!(result.compatible);
    assert_eq!(result.diagnostics[0].severity, SeverityLevel::Warning);
}
