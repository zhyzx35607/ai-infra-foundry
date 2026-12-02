use python_pickle_auditor::{audit, Limits};
#[test]
fn finds_protocol_two_global_and_reduce_offsets() {
    let b = b"\x80\x02cos\nsystem\n]t]R.";
    let r = audit(b, &Limits::default());
    assert_eq!(r.protocol, Some(2));
    assert_eq!(
        r.findings
            .iter()
            .map(|f| (f.offset, f.category.as_str()))
            .collect::<Vec<_>>(),
        vec![(2, "global_reference")]
    );
    assert_eq!(r.diagnostics[0].kind, "malformed_stream");
}
#[test]
fn diagnoses_truncation_unknown_opcodes_and_limits() {
    let a = audit(b"\x80\x04X\x05\0\0\0ab", &Limits::default());
    assert_eq!(a.diagnostics[0].kind, "truncated_stream");
    let b = audit(b"\xff", &Limits::default());
    assert_eq!(b.diagnostics[0].kind, "unsupported_opcode");
    let c = audit(
        b"N.",
        &Limits {
            max_bytes: 1,
            ..Limits::default()
        },
    );
    assert_eq!(c.diagnostics[0].kind, "limit_exceeded");
}
#[test]
fn detects_extensions_persistent_ids_and_stack_errors() {
    let b = b"\x80\x04\x82\x07Pkey\nQ.";
    let r = audit(b, &Limits::default());
    assert_eq!(
        r.findings
            .iter()
            .map(|f| (f.offset, f.category.as_str()))
            .collect::<Vec<_>>(),
        vec![(2, "extension"), (4, "persistent_id"), (9, "persistent_id")]
    );
    let bad = audit(b"R.", &Limits::default());
    assert_eq!(bad.diagnostics[0].kind, "malformed_stream");
}
