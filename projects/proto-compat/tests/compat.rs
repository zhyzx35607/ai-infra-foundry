use proto_compat::{compare, parse, Policy};

fn diff(old: &str, new: &str) -> Vec<String> {
    let old = parse(old, "old.proto").unwrap();
    let new = parse(new, "new.proto").unwrap();
    compare(&old, &new, Policy::default())
        .diagnostics
        .into_iter()
        .map(|d| d.code)
        .collect()
}

#[test]
fn identifies_renumbering_wire_change_and_reserved_reuse() {
    let old = r#"syntax = "proto3"; message Event { string id = 1; int32 count = 2; }"#;
    let renumbered = r#"syntax = "proto3"; message Event { string id = 4; int32 count = 2; }"#;
    assert!(diff(old, renumbered).contains(&"FIELD_RENUMBERED".into()));
    let wire = r#"syntax = "proto3"; message Event { string id = 1; string count = 2; }"#;
    assert!(diff(old, wire).contains(&"FIELD_WIRE_TYPE_CHANGED".into()));
    let reuse =
        r#"syntax = "proto3"; message Event { string id = 1; int32 count = 2; reserved 4; }"#;
    let reuse_candidate =
        r#"syntax = "proto3"; message Event { string id = 1; int32 count = 2; string newer = 4; }"#;
    assert!(diff(reuse, reuse_candidate).contains(&"RESERVED_FIELD_REUSED".into()));
}

#[test]
fn reports_required_field_and_enum_evolution() {
    let old =
        r#"syntax="proto2"; message M { optional int32 n=1; } enum State { UNKNOWN=0; READY=1; }"#;
    let new = r#"syntax="proto2"; message M { optional int32 n=1; required int32 r=2; } enum State { UNKNOWN=0; READY=2; NEW=3; }"#;
    let codes = diff(old, new);
    assert!(codes.contains(&"REQUIRED_FIELD_ADDED".into()));
    assert!(codes.contains(&"ENUM_VALUE_RENUMBERED".into()));
    assert!(codes.contains(&"ENUM_VALUE_ADDED".into()));
}

#[test]
fn parser_retains_oneofs_and_locations_and_rejects_truncated_input() {
    let schema = parse(
        "syntax = \"proto3\"; message M { oneof pick { string a = 1; int32 b = 2; } }",
        "x.proto",
    )
    .unwrap();
    assert_eq!(
        schema.messages["M"].fields[&1].oneof.as_deref(),
        Some("pick")
    );
    assert_eq!(schema.messages["M"].fields[&1].location.file, "x.proto");
    assert!(parse("syntax=\"proto3\"; message M { string x=1;", "bad.proto").is_err());
}
