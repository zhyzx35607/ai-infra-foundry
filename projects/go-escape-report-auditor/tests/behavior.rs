use go_escape_report_auditor::{compare, parse, ChangeKind, Confidence};
#[test]
fn fixtures_produce_attributed_stable_diff_and_diagnostics() {
    let old = parse(include_str!("../fixtures/baseline.txt"));
    let new = parse(include_str!("../fixtures/current.txt"));
    assert_eq!(old.escapes[0].function, "example.com/app.Build");
    assert_eq!(old.escapes[0].confidence, Confidence::High);
    assert_eq!(new.diagnostics.len(), 1);
    let diff = compare(&old, &new);
    assert_eq!(diff.len(), 2);
    assert!(matches!(diff[0].kind, ChangeKind::Changed));
    assert!(matches!(diff[1].kind, ChangeKind::New));
}
#[test]
fn malformed_escape_is_reported_without_losing_valid_records() {
    let r = parse("# f\nnoise.go:x:2: v escapes to heap\na.go:4:1: v escapes to heap\n");
    assert_eq!(r.escapes.len(), 1);
    assert_eq!(r.diagnostics.len(), 1);
}

#[test]
fn diagnostic_message_separator_preserves_colons_in_source_path() {
    let report = parse("# f\n/work tree: generated/a.go:4:12: value escapes to heap\n");
    assert_eq!(report.diagnostics.len(), 0);
    assert_eq!(report.escapes.len(), 1);
    assert_eq!(report.escapes[0].file, "/work tree: generated/a.go");
    assert_eq!((report.escapes[0].line, report.escapes[0].column), (4, 12));
}
