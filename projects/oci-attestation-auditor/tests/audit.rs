use oci_attestation_auditor::audit;

fn fixture(name: &str) -> Vec<u8> { std::fs::read(format!("fixtures/{name}.json")).unwrap() }

#[test]
fn valid_binding_passes_and_findings_are_empty() {
    let r=audit(&fixture("valid")); assert!(r.policy_passed); assert!(r.complete); assert!(r.findings.is_empty());
}
#[test]
fn malformed_and_mismatched_evidence_are_reported() {
    assert!(audit(&fixture("malformed")).findings.iter().any(|f|f.code=="malformed_envelope"));
    assert!(audit(&fixture("mismatch")).findings.iter().any(|f|f.code=="subject_mismatch"));
}
#[test]
fn policy_failure_is_distinct_from_incomplete_evidence() {
    let r=audit(&fixture("policy-failure")); assert!(!r.policy_passed); assert!(r.complete); assert!(r.findings.iter().any(|f|f.code=="required_builder_missing"));
}
