use kv_protocol_compat_auditor::{compare, parse, Direction, Severity};

#[test]
fn fixture_additions_and_default_change_are_deterministic() {
    let old = parse(include_bytes!("../fixtures/baseline.json")).unwrap();
    let new = parse(include_bytes!("../fixtures/candidate.json")).unwrap();
    let report = compare(&old, &new);
    assert!(!report.compatible);
    assert_eq!(report.findings, compare(&old, &new).findings);
    assert!(report.findings.iter().any(|f| f.code == "optional_field_added" && f.severity == Severity::Warning && f.direction == Direction::OldClientNewServer));
    assert!(report.findings.iter().any(|f| f.code == "default_changed"));
    assert!(report.findings.iter().any(|f| f.code == "error_variant_added" && f.direction == Direction::NewClientOldServer));
}
#[test]
fn request_requiredness_and_enum_growth_have_directional_breakage() {
    let old = br#"{"version":1,"operations":{"put":{"request":{"fields":{"mode":{"type":{"kind":"enum","values":["a"]},"required":false}}}}}}"#;
    let new = br#"{"version":2,"operations":{"put":{"request":{"fields":{"mode":{"type":{"kind":"enum","values":["a","b"]},"required":true}}}}}}"#;
    let findings = compare(&parse(old).unwrap(), &parse(new).unwrap()).findings;
    assert!(findings.iter().any(|f| f.code == "enum_value_added" && f.direction == Direction::OldClientNewServer));
    assert!(findings.iter().any(|f| f.code == "field_became_required" && f.direction == Direction::OldClientNewServer));
}
#[test]
fn rejects_unknown_and_oversized_schema_shapes() {
    assert!(parse(br#"{"version":1,"operations":{},"extra":true}"#).is_err());
    assert!(parse(&vec![b' '; 1_048_577]).is_err());
}
