use riscv_trace_analyzer::{analyze, Config, Xlen};

#[test]
fn decodes_mix_hazards_targets_and_unsupported_explicitly() {
    let fixture = include_bytes!("../fixtures/reference.jsonl");
    let report = analyze(&fixture[..], &Config::default());
    assert_eq!(report.valid_instructions, 4);
    assert_eq!(report.unsupported_instructions, 1);
    assert_eq!(
        report.instructions[4].unsupported.as_deref(),
        Some("system_instruction_unsupported")
    );
    assert_eq!(report.control_flow.unique_branch_targets, vec![0x1014]);
    assert_eq!(report.pipeline.load_use_stalls, 1);
    assert_eq!(report.pipeline.retired_instructions, 4);
}

#[test]
fn malformed_lines_and_word_bounds_are_diagnostic() {
    let fixture = include_bytes!("../fixtures/malformed.jsonl");
    let report = analyze(&fixture[..], &Config::default());
    assert_eq!(report.unsupported_instructions, 1);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .map(|d| d.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["malformed_json", "word_out_of_range", "invalid_record"]
    );
}

#[test]
fn rv32_rejects_rv64_word_operations() {
    let report = analyze(
        &b"{\"pc\":0,\"word\":\"0x0000001b\"}\n"[..],
        &Config {
            xlen: Xlen::X32,
            ..Config::default()
        },
    );
    assert_eq!(report.unsupported_instructions, 1);
    assert_eq!(
        report.instructions[0].unsupported.as_deref(),
        Some("rv64_instruction_in_rv32_mode")
    );
}
