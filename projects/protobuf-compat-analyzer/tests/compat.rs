use protobuf_compat_analyzer::{compare, parse, Policy, SeverityLevel};

fn diagnostics(old: &str, new: &str, policy: Policy) -> Vec<String> {
    let old = parse(old, "old.proto").unwrap();
    let new = parse(new, "new.proto").unwrap();
    compare(&old, &new, policy)
        .diagnostics
        .into_iter()
        .map(|item| item.code)
        .collect()
}

#[test]
fn additive_and_field_number_reuse_are_distinguished() {
    let old = "syntax=\"proto3\"; message M { string name=1; }";
    let additive = "syntax=\"proto3\"; message M { string name=1; int32 count=2; }";
    assert!(diagnostics(old, additive, Policy::default()).contains(&"FIELD_ADDED".into()));

    let reuse = "syntax=\"proto3\"; message M { int32 count=1; }";
    assert!(diagnostics(old, reuse, Policy::default()).contains(&"FIELD_NUMBER_REUSED".into()));

    let renumbered = "syntax=\"proto3\"; message M { string name=2; }";
    assert!(diagnostics(old, renumbered, Policy::default()).contains(&"FIELD_RENUMBERED".into()));
}

#[test]
fn enum_and_directional_policy_changes_are_reported() {
    let old = "syntax=\"proto3\"; enum State { UNKNOWN=0; READY=1; }";
    let new = "syntax=\"proto3\"; enum State { UNKNOWN=0; READY=1; BUSY=2; }";
    assert!(diagnostics(old, new, Policy::default()).contains(&"ENUM_VALUE_ADDED".into()));
    let strict_enum = Policy {
        enum_addition_breaks: true,
        ..Policy::default()
    };
    assert!(diagnostics(old, new, strict_enum).contains(&"ENUM_VALUE_ADDED".into()));

    let old = "syntax=\"proto3\"; message M { string name=1; }";
    let new = "syntax=\"proto3\"; message M { int32 name=1; }";
    assert!(diagnostics(old, new, Policy::default()).contains(&"FIELD_WIRE_TYPE_CHANGED".into()));
    let relaxed = Policy {
        breaking_severity: SeverityLevel::Warning,
        ..Policy::default()
    };
    let old_schema = parse(old, "old.proto").unwrap();
    let new_schema = parse(new, "new.proto").unwrap();
    assert!(compare(&old_schema, &new_schema, relaxed).compatible);
}

#[test]
fn reservations_oneofs_and_bounds_are_validated() {
    let reused = "syntax=\"proto3\"; message M { reserved 4; string x=4; }";
    assert!(parse(reused, "bad.proto").is_err());
    let old = "syntax=\"proto3\"; message M { string x=4; }";
    let new = "syntax=\"proto3\"; message M { reserved 4; }";
    assert!(diagnostics(old, new, Policy::default()).contains(&"FIELD_REMOVED_RESERVED".into()));
    assert!(parse(
        "syntax=\"proto3\"; message M { oneof x { string a=1; } oneof x { string b=2; } }",
        "bad.proto"
    )
    .is_err());
    assert!(parse("syntax=\"proto3\"; message M { reserved 0; }", "bad.proto").is_err());
    assert!(parse(&" ".repeat(4 * 1024 * 1024 + 1), "large.proto").is_err());
}
