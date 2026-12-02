use rust_unsafe_auditor::{analyze_path, json, Config};
use std::path::Path;

#[test]
fn inventories_exposure_and_reports_unsupported_syntax_deterministically() {
    let report = analyze_path(Path::new("tests/fixtures"), &Config::default());
    assert_eq!(report.files_scanned, 2);
    assert!(!report.complete);
    assert!(report.diagnostics.iter().any(|d| d.code == "MACRO_UNEXPANDED"));
    assert!(report.diagnostics.iter().any(|d| d.code == "PARSE_ERROR"));
    assert!(report.findings.iter().any(|f| f.rule == "PUBLIC_UNSAFE_API" && f.enclosing_api.as_deref() == Some("read_one")));
    assert!(report.findings.iter().any(|f| f.rule == "UNSAFE_IN_PUBLIC_API" && f.enclosing_api.as_deref() == Some("wrapper")));
    assert!(report.findings.iter().any(|f| f.rule == "UNSAFE_TRAIT_IMPL"));
    let first = json(&report).unwrap();
    let second = json(&analyze_path(Path::new("tests/fixtures"), &Config::default())).unwrap();
    assert_eq!(first, second);
}
