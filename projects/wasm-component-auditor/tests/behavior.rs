use std::{fs, process::Command};
use wasm_component_auditor::{audit_bytes, AuditError, Limits, Policy};

fn empty_component() -> Vec<u8> {
    vec![0, 97, 115, 109, 13, 0, 1, 0]
}

fn function_component() -> Vec<u8> {
    let mut bytes = empty_component();
    // One component function type: (value: u32) -> u32.
    bytes.extend([
        7, 12, 1, 0x40, 1, 5, b'v', b'a', b'l', b'u', b'e', 0x79, 0, 0x79,
    ]);
    // One import whose type index is zero.
    bytes.extend([10, 16, 1, 0, 11]);
    bytes.extend(b"api:foo/bar");
    bytes.extend([1, 0]);
    bytes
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

#[test]
fn inventories_function_signature_and_checks_compatibility_policy() {
    let policy = Policy {
        forbidden_interface_prefixes: vec!["api:foo".into()],
        expected_function_signatures: [("api:foo/bar".into(), "(value:u32)->u32".into())].into(),
        ..Policy::default()
    };
    let inventory = audit_bytes(&function_component(), &Limits::default(), &policy).unwrap();
    assert_eq!(inventory.functions[0].signature, "(value:u32)->u32");
    assert_eq!(inventory.interface_shapes[0].name, "api:foo/bar");
    assert_eq!(inventory.policy_violations[0].code, "forbidden_interface");
    assert!(inventory.resources.is_empty());

    let incompatible = Policy {
        expected_function_signatures: [("api:foo/bar".into(), "()->()".into())].into(),
        ..Policy::default()
    };
    let inventory = audit_bytes(&function_component(), &Limits::default(), &incompatible).unwrap();
    assert_eq!(
        inventory.policy_violations[0].code,
        "function_signature_mismatch"
    );
}

#[test]
fn cli_emits_identical_typed_findings() {
    let path = std::env::temp_dir().join(format!("wasm-auditor-{}.wasm", std::process::id()));
    fs::write(&path, function_component()).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_wasm-component-auditor"))
            .arg(&path)
            .output()
            .unwrap()
    };
    let first = run();
    let second = run();
    let _ = fs::remove_file(&path);
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(first.stdout, second.stdout);
    let report: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["functions"][0]["signature"], "(value:u32)->u32");
}
