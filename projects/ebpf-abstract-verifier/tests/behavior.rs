use ebpf_abstract_verifier::{parse_json_program, verify, verify_with_limit, INSN_SIZE};
use std::process::Command;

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
    p.extend(insn(0xb7, 0, 0, 0));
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
    p.extend(insn(0x7b, 0x1a, -512, 0));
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

#[test]
fn abstract_transfer_rejects_unsound_states() {
    let mut uninitialized_store = Vec::new();
    uninitialized_store.extend(insn(0xb7, 0, 0, 0));
    uninitialized_store.extend(insn(0x7b, 0x1a, -8, 0));
    uninitialized_store.extend(insn(0x95, 0, 0, 0));
    let store = verify(&uninitialized_store);
    assert!(!store.accepted);
    assert_eq!(store.pc, Some(1));
    assert!(store.message.contains("uninitialized register r1"));

    let mut load_frame_pointer = Vec::new();
    load_frame_pointer.extend(insn(0xb7, 0, 0, 0));
    load_frame_pointer.extend(insn(0x7b, 0x0a, -8, 0));
    load_frame_pointer.extend(insn(0x79, 0xaa, -8, 0));
    load_frame_pointer.extend(insn(0x95, 0, 0, 0));
    let load = verify(&load_frame_pointer);
    assert!(!load.accepted);
    assert_eq!(load.pc, Some(2));

    // MOV64_IMM sign extends -1; unsigned JGT therefore takes the edge to the
    // uninitialized read at instruction 4.
    let mut unsigned_branch = Vec::new();
    unsigned_branch.extend(insn(0xb7, 0, 0, 0));
    unsigned_branch.extend(insn(0xb7, 1, 0, -1));
    unsigned_branch.extend(insn(0x25, 1, 1, 0));
    unsigned_branch.extend(insn(0x95, 0, 0, 0));
    unsigned_branch.extend(insn(0x07, 2, 0, 1));
    unsigned_branch.extend(insn(0x95, 0, 0, 0));
    let branch = verify(&unsigned_branch);
    assert!(!branch.accepted);
    assert_eq!(branch.pc, Some(4));

    // The back edge re-enters the MOV that restores the counter, so this loop
    // never makes progress even though it contains one SUB instruction.
    let mut reset_counter_loop = Vec::new();
    reset_counter_loop.extend(insn(0xb7, 1, 0, 1));
    reset_counter_loop.extend(insn(0x17, 1, 0, 1));
    reset_counter_loop.extend(insn(0xb7, 1, 0, 1));
    reset_counter_loop.extend(insn(0x25, 1, -3, 0));
    reset_counter_loop.extend(insn(0xb7, 0, 0, 0));
    reset_counter_loop.extend(insn(0x95, 0, 0, 0));
    let loop_report = verify(&reset_counter_loop);
    assert!(!loop_report.accepted);
    assert_eq!(loop_report.pc, Some(3));
}

#[test]
fn cli_emits_stable_json_for_bytecode_and_limits() {
    let binary = env!("CARGO_BIN_EXE_ebpf-abstract-verifier");
    let fixture = |name: &str| format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let run = |args: &[&str]| {
        Command::new(binary)
            .args(args)
            .output()
            .expect("verifier CLI should run")
    };

    let valid_path = fixture("bounded-loop.bin");
    let valid_args = ["--bytecode", valid_path.as_str()];
    let valid = run(&valid_args);
    let valid_again = run(&valid_args);
    assert!(valid.status.success());
    assert_eq!(valid.stdout, valid_again.stdout);
    let valid_json = String::from_utf8(valid.stdout).unwrap();
    assert_eq!(
        valid_json,
        "{\"accepted\":true,\"instruction_count\":5,\"explored_states\":9,\"max_steps\":9,\"pc\":null,\"message\":\"all reachable paths terminate; register and stack accesses are safe\",\"diagnostics\":[]}\n"
    );

    let invalid_path = fixture("malformed-jump.bin");
    let invalid_args = ["--bytecode", invalid_path.as_str()];
    let invalid = run(&invalid_args);
    let invalid_again = run(&invalid_args);
    assert_eq!(invalid.status.code(), Some(1));
    assert_eq!(invalid.stdout, invalid_again.stdout);
    let invalid_json = String::from_utf8(invalid.stdout).unwrap();
    assert!(invalid_json.contains("\"pc\":0"));
    assert!(invalid_json.contains("\"message\":\"jump target 21 is outside program\""));
    assert!(invalid_json.contains("\"diagnostics\":[{\"pc\":0,"));

    let limited_path = fixture("bounded-loop.bin");
    let limited_args = ["--bytecode", "--max-states", "7", limited_path.as_str()];
    let limited = run(&limited_args);
    assert_eq!(limited.status.code(), Some(1));
    let limited_json = String::from_utf8(limited.stdout).unwrap();
    assert!(limited_json.contains("\"accepted\":false"));
    assert!(limited_json.contains("\"pc\":3"));
    assert!(limited_json.contains("analysis state limit"));
    assert!(limited_json.contains("\"explored_states\":7"));
    assert!(limited_json.contains("\"diagnostics\":[{\"pc\":3,"));

    let stack_path = fixture("out-of-bounds-stack.bin");
    let stack_args = ["--bytecode", stack_path.as_str()];
    let stack = run(&stack_args);
    assert_eq!(stack.status.code(), Some(1));
    let stack_json = String::from_utf8(stack.stdout).unwrap();
    assert!(stack_json.contains("\"pc\":1"));
    assert!(stack_json.contains("outside [-512, 0)"));
}
