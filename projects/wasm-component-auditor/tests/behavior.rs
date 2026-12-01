use wasm_component_auditor::{audit_bytes, AuditError, Limits, Policy};

fn empty_component() -> Vec<u8> {
    vec![0, 97, 115, 109, 13, 0, 1, 0]
}

#[test]
fn audits_valid_component_and_applies_policy_deterministically() {
    let bytes = empty_component();
    let policy = Policy {
        require_exports: vec!["run".into()],
        ..Policy::default()
    };
    let first = audit_bytes(&bytes, &Limits::default(), &policy).unwrap();
    let second = audit_bytes(&bytes, &Limits::default(), &policy).unwrap();
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
    assert_eq!(first.policy_violations[0].code, "missing_export");
}

#[test]
fn rejects_malformed_and_bounded_inputs() {
    let limits = Limits {
        input_bytes: 8,
        ..Limits::default()
    };
    assert!(matches!(
        audit_bytes(&[0; 9], &limits, &Policy::default()),
        Err(AuditError::InputLimit)
    ));
    assert!(matches!(
        audit_bytes(
            &[0, 97, 115, 109, 13, 0, 1, 0, 0],
            &limits,
            &Policy::default()
        ),
        Err(AuditError::InputLimit)
    ));
    assert!(matches!(
        audit_bytes(
            &[0, 97, 115, 109, 13, 0, 1],
            &Limits::default(),
            &Policy::default()
        ),
        Err(AuditError::Parse(_))
    ));
}
