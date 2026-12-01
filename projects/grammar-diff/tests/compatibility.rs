use grammar_diff::{compare, stable_json, Classification, Direction, Schema};
fn schema(s: &str) -> Schema {
    Schema::parse_str(s).unwrap()
}
#[test]
fn directional_required_and_enum_changes_have_pointer_paths() {
    let old = schema(
        r#"{"type":"object","properties":{"mode":{"type":"string","enum":["a","b"]}},"required":["mode"]}"#,
    );
    let new = schema(
        r#"{"type":"object","properties":{"mode":{"type":"string","enum":["a"]},"id":{"type":"integer"}},"required":["mode","id"]}"#,
    );
    let r = compare(&old, &new);
    assert!(!r.old_to_new_compatible);
    assert!(r
        .changes
        .iter()
        .any(|c| c.path == "/properties/id" && c.kind == "required_added"));
    assert!(r
        .changes
        .iter()
        .any(|c| c.classification == Classification::Breaking
            && c.direction == Direction::OldToNew
            && c.kind == "enum_narrowed"));
    assert_eq!(stable_json(&r).unwrap(), stable_json(&r).unwrap());
}
#[test]
fn widening_is_directional_and_escaped_paths_are_stable() {
    let a = schema(r#"{"type":"object","properties":{"x/y":{"type":"string","enum":["a"]}}}"#);
    let b = schema(r#"{"type":"object","properties":{"x/y":{"type":"string","enum":["a","b"]}}}"#);
    let r = compare(&a, &b);
    assert!(r.old_to_new_compatible);
    assert!(r
        .changes
        .iter()
        .any(|c| c.path == "/properties/x~1y" && c.classification == Classification::Widening));
}
#[test]
fn parser_rejects_unsupported_or_unbounded_shapes() {
    assert!(Schema::parse_str(r#"{"type":"string","pattern":"x"}"#)
        .unwrap_err()
        .contains("unsupported keyword"));
    assert!(Schema::parse_str(r#"{"type":"array"}"#)
        .unwrap_err()
        .contains("require items"));
}
