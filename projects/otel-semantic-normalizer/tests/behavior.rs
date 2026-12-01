use otel_semantic_normalizer::{read_migration, transform_jsonl};
use std::io::Cursor;

#[test]
fn migrations_preserve_unknowns_and_report_collision_and_loss() {
    let migration = read_migration(Cursor::new(include_bytes!("../fixtures/v1-to-v2.json"))).unwrap();
    let fixture = include_bytes!("../fixtures/spans.jsonl");
    let mut first = Vec::new();
    let (_, diagnostics) = transform_jsonl(Cursor::new(fixture), &mut first, &migration).unwrap();
    let mut second = Vec::new();
    transform_jsonl(Cursor::new(fixture), &mut second, &migration).unwrap();
    assert_eq!(first, second);
    let output = String::from_utf8(first).unwrap();
    assert!(output.contains("custom.keep"));
    assert!(output.contains("opaque"));
    assert!(!output.contains("http.method"));
    assert!(diagnostics.iter().any(|d| d.code == "collision" && d.rule_id.as_deref() == Some("http-method-rename")));
    assert!(diagnostics.iter().any(|d| d.code == "lossy_conversion" && d.rule_id.as_deref() == Some("http-status-rename")));
}
