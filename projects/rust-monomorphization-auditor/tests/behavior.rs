use rust_monomorphization_auditor::analyze;
use std::path::Path;

#[test]
fn counts_distinct_explicit_instantiations_with_provenance() {
    let report = analyze(Path::new("fixtures/repeated")).unwrap();
    assert_eq!(report.aggregate.estimated_function_instantiations, 2);
    let finding = report
        .findings
        .iter()
        .find(|f| f.category == "generic_expansion")
        .unwrap();
    assert_eq!(finding.subject, "identity");
    assert_eq!(finding.estimated_instantiations, 2);
    assert_eq!(finding.location.file, "src/lib.rs");
    assert_eq!(finding.location.line, 1);
    assert_eq!(finding.evidence_paths.len(), 3);
}
