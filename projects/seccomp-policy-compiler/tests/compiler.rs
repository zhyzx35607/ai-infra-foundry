use seccomp_policy_compiler::{compile, compile_json, parse_policy, Action};

#[test]
fn fixtures_compile_with_expected_coverage_and_stable_json() {
    for name in ["allow.json", "deny.json"] {
        let input = std::fs::read_to_string(format!("fixtures/{name}")).unwrap();
        let policy = parse_policy(&input).unwrap();
        let compiled = compile(&policy).unwrap();
        assert!(compiled.instructions.len() < 4096);
        assert!(compiled
            .coverage
            .iter()
            .any(|coverage| coverage.action == Action::Allow));
        assert!(compiled.coverage.iter().any(|coverage| {
            coverage.action
                == if name == "allow.json" {
                    Action::Errno
                } else {
                    Action::Kill
                }
                && coverage
                    .syscalls
                    .iter()
                    .any(|syscall| syscall.starts_with("*"))
        }));
        if name == "deny.json" {
            assert!(compiled.coverage.iter().any(|coverage| {
                coverage.action == Action::Errno
                    && coverage
                        .cases
                        .iter()
                        .any(|case| case.starts_with("ioctl when "))
            }));
        }
        assert_eq!(compile_json(&input).unwrap(), compile_json(&input).unwrap());
        for instruction in &compiled.instructions {
            if instruction.code == 0x05 {
                assert!(
                    instruction.index + 1 + (instruction.k as usize) < compiled.instructions.len()
                );
            } else if matches!(instruction.code, 0x15 | 0x25 | 0x35) {
                for distance in [instruction.jt, instruction.jf] {
                    assert!(
                        instruction.index + 1 + (distance as usize) < compiled.instructions.len()
                    );
                }
            }
        }
    }
}

#[test]
fn reports_shadowing_and_rejects_bad_predicates() {
    let policy = parse_policy(r#"{"architecture":"x86_64","default_action":"kill","rules":[{"syscall":"read","action":"allow"},{"syscall":"read","action":"errno"}]}"#).unwrap();
    assert_eq!(
        compile(&policy).unwrap().diagnostics[0].code,
        "unreachable_rule"
    );
    assert!(parse_policy(r#"{"architecture":"x86_64","default_action":"kill","rules":[{"syscall":"read","action":"allow","args":[{"op":"eq","arg":6,"value":0}]}]}"#).is_err());
}
