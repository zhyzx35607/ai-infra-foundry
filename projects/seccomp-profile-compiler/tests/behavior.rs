use seccomp_profile_compiler::{compile, parse_policy, report};

#[test]
fn fixtures_compile_to_stable_architecture_specific_plans() {
    for (fixture, arch, number) in [
        (include_str!("fixtures/x86_64.json"), "x86_64", 1),
        (include_str!("fixtures/aarch64.json"), "aarch64", 56),
    ] {
        let first = compile(parse_policy(fixture).unwrap()).unwrap();
        let second = compile(parse_policy(fixture).unwrap()).unwrap();
        assert_eq!(first.instructions, second.instructions);
        let output = report(&first).to_string();
        assert!(output.contains(arch));
        assert!(first.syscalls.values().any(|value| *value == number));
    }
}

#[test]
fn invalid_policy_conflicts_and_unknown_syscalls_are_rejected() {
    let unknown = r#"{"version":1,"architecture":"x86_64","default_action":{"action":"kill"},"rules":[{"syscall":"made_up","action":{"action":"allow"}}]}"#;
    assert!(compile(parse_policy(unknown).unwrap())
        .unwrap_err()
        .to_string()
        .contains("unknown syscall"));
    let conflict = r#"{"version":1,"architecture":"x86_64","default_action":{"action":"kill"},"rules":[{"syscall":"read","action":{"action":"allow"}},{"syscall":"read","action":{"action":"kill"}}]}"#;
    assert!(compile(parse_policy(conflict).unwrap())
        .unwrap_err()
        .to_string()
        .contains("conflicting duplicate"));
}
