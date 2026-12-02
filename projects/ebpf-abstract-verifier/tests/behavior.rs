use ebpf_abstract_verifier::{parse_json_program, verify, verify_with_limit, INSN_SIZE};
fn insn(code: u8, regs: u8, off: i16, imm: i32) -> [u8; 8] {
    let mut b = [0; 8];
    b[0] = code;
    b[1] = regs;
    b[2..4].copy_from_slice(&off.to_le_bytes());
    b[4..8].copy_from_slice(&imm.to_le_bytes());
    b
}
#[test]
fn bounded_loop_and_stack_round_trip_accept() {
    let mut p = Vec::new();
    p.extend(insn(0x7b, 0xa, -8, 0));
    p.extend(insn(0x79, 0xa2, -8, 0));
    p.extend(insn(0xb7, 1, 0, 3));
    p.extend(insn(0x17, 1, 0, 1));
    p.extend(insn(0x25, 1, -2, 0));
    p.extend(insn(0xb7, 0, 0, 0));
    p.extend(insn(0x95, 0, 0, 0));
    let r = verify(&p);
    assert!(r.accepted, "{}", r.message);
}
#[test]
fn malformed_jump_and_bad_stack_are_rejected_at_instruction() {
    let jump = verify(&insn(0x05, 0, 12, 0));
    assert!(!jump.accepted);
    assert_eq!(jump.pc, Some(0));
    let mut p = Vec::new();
    p.extend(insn(0xb7, 1, 0, 7));
    p.extend(insn(0x7b, 0xa, -512, 0));
    p.extend(insn(0xb7, 0, 0, 0));
    p.extend(insn(0x95, 0, 0, 0));
    assert!(verify(&p).accepted);
    let mut p = Vec::new();
    p.extend(insn(0xb7, 1, 0, 7));
    p.extend(insn(0x7b, 0xa, -4, 0));
    p.extend(insn(0x95, 0, 0, 0));
    let r = verify(&p);
    assert!(!r.accepted);
    assert_eq!(r.pc, Some(1));
}
#[test]
fn decoder_rejects_partial_instruction() {
    let r = verify(&[1; INSN_SIZE + 1]);
    assert!(!r.accepted);
    assert_eq!(r.pc, None);
}
#[test]
fn nonterminating_cycle_is_rejected() {
    let r = verify(&insn(0x05, 0, -1, 0));
    assert!(!r.accepted);
    assert_eq!(r.pc, Some(0));
}

#[test]
fn json_program_and_limits_have_stable_witnesses() {
    let safe = parse_json_program(r#"[{"op":"mov","dst":1,"imm":7},{"op":"store","src":1,"off":-8},{"op":"load","dst":2,"off":-8},{"op":"mov","dst":0,"imm":0},{"op":"exit"}]"#).unwrap();
    assert!(verify(&safe).accepted);

    let unsafe_stack =
        parse_json_program(r#"[{"op":"load","dst":0,"off":-8},{"op":"exit"}]"#).unwrap();
    let first = verify(&unsafe_stack);
    let second = verify(&unsafe_stack);
    assert!(!first.accepted);
    assert_eq!(first.pc, Some(0));
    assert_eq!(first.message, second.message);

    let out_of_bounds =
        parse_json_program(r#"[{"op":"store","src":0,"off":0},{"op":"exit"}]"#).unwrap();
    assert_eq!(verify(&out_of_bounds).pc, Some(0));

    let bounded = insn(0x95, 0, 0, 0);
    let limited = verify_with_limit(&bounded, 0);
    assert!(!limited.accepted);
    assert_eq!(limited.pc, None);
}

#[test]
fn exit_register_and_frame_pointer_are_checked() {
    let uninitialized_exit = verify(&insn(0x95, 0, 0, 0));
    assert!(!uninitialized_exit.accepted);
    assert_eq!(uninitialized_exit.pc, Some(0));
    assert!(uninitialized_exit.message.contains("r0 is uninitialized"));

    let write_frame_pointer = verify(&insn(0xb7, 10, 0, 0));
    assert!(!write_frame_pointer.accepted);
    assert_eq!(write_frame_pointer.pc, Some(0));
}

#[test]
fn configured_limit_applies_to_bytecode() {
    let mut bounded = Vec::new();
    bounded.extend(insn(0xb7, 0, 0, 1));
    bounded.extend(insn(0x95, 0, 0, 0));
    let limited = verify_with_limit(&bounded, 1);
    assert!(!limited.accepted);
    assert_eq!(limited.pc, None);
    assert!(limited.message.contains("state limit"));
}
