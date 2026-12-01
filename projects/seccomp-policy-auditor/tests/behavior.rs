use seccomp_policy_auditor::{analyze, evaluate, parse, EvaluationInput, RawInsn};

fn ins(code: u16, jt: u8, jf: u8, k: u32) -> RawInsn {
    RawInsn { code, jt, jf, k }
}

#[test]
fn evaluates_actions_and_reports_unreachable_code() {
    for (action, raw) in [
        ("allow", 0x7fff0000),
        ("errno", 0x00050002),
        ("trap", 0x00030000),
        ("kill_process", 0x80000000),
    ] {
        let code = parse(&[ins(0x06, 0, 0, raw), ins(0x06, 0, 0, 0)]).unwrap();
        assert_eq!(analyze(&code).unwrap(), vec![1]);
        let decision = evaluate(
            &code,
            &EvaluationInput {
                arch: 0xc000003e,
                syscall: 39,
                args: [0; 6],
            },
        )
        .unwrap();
        assert_eq!(decision.action, action);
    }
}

#[test]
fn rejects_invalid_jumps_and_nonterminating_paths() {
    let bad = parse(&[ins(0x05, 0, 0, 4), ins(0x06, 0, 0, 0)]).unwrap();
    assert!(analyze(&bad)
        .unwrap_err()
        .message
        .contains("outside program"));
    let unterminated =
        parse(&[ins(0x15, 0, 1, 0), ins(0x06, 0, 0, 0), ins(0x00, 0, 0, 1)]).unwrap();
    assert!(analyze(&unterminated)
        .unwrap_err()
        .message
        .contains("falls off"));
}

#[test]
fn branches_on_arch_and_syscall_number() {
    let raw = [
        ins(0x20, 0, 0, 4),
        ins(0x15, 0, 1, 0xc000003e),
        ins(0x06, 0, 0, 0x7fff0000),
        ins(0x06, 0, 0, 0x00030000),
    ];
    let code = parse(&raw).unwrap();
    let decision = evaluate(
        &code,
        &EvaluationInput {
            arch: 0xc000003e,
            syscall: 1,
            args: [0; 6],
        },
    )
    .unwrap();
    assert_eq!(decision.action, "allow");
}
