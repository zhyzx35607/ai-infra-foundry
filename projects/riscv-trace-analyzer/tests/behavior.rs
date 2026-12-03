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

    let out_of_range_pc = analyze(
        &b"{\"pc\":4294967296,\"word\":0}\n"[..],
        &Config {
            xlen: Xlen::X32,
            ..Config::default()
        },
    );
    assert_eq!(out_of_range_pc.instructions.len(), 0);
    assert_eq!(out_of_range_pc.diagnostics[0].kind, "pc_out_of_range");
}

#[test]
fn immediate_fields_and_invalid_records_do_not_create_false_hazards() {
    let trace = b"{\"pc\":0,\"word\":\"0x00002083\"}\n{\"pc\":4,\"word\":\"0x00100113\"}\n{\"pc\":8,\"word\":\"0x00002083\"}\nnot-json\n{\"pc\":16,\"word\":\"0x00008113\"}\n";
    let report = analyze(&trace[..], &Config::default());

    assert_eq!(report.pipeline.data_hazards, 0);
    assert_eq!(report.pipeline.load_use_stalls, 0);
}

#[test]
fn blank_lines_are_skipped_and_oversized_records_are_diagnosed() {
    let trace = b"\n  \t\n{\"pc\":0,\"word\":0}xxxxxxxx\n{\"pc\":4,\"word\":0}\n";
    let report = analyze(
        &trace[..],
        &Config {
            max_line_bytes: 20,
            ..Config::default()
        },
    );

    assert_eq!(report.records, 2);
    assert_eq!(report.instructions.len(), 1);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].line, 3);
    assert_eq!(report.diagnostics[0].kind, "record_too_large");
}

#[test]
fn direct_branch_outcomes_and_indirect_jump_successors_are_reported_conservatively() {
    let branch_fallthrough = b"{\"pc\":0,\"word\":\"0x00000463\"}\n{\"pc\":4,\"word\":0}\n";
    let fallthrough_report = analyze(&branch_fallthrough[..], &Config::default());
    assert_eq!(fallthrough_report.control_flow.taken_targets_observed, 0);
    assert_eq!(fallthrough_report.control_flow.unique_branch_targets, [8]);

    let branch_taken = b"{\"pc\":0,\"word\":\"0x00000463\"}\n{\"pc\":8,\"word\":0}\n";
    let taken_report = analyze(&branch_taken[..], &Config::default());
    assert_eq!(taken_report.control_flow.taken_targets_observed, 1);

    let jalr = b"{\"pc\":0,\"word\":\"0x00008067\"}\n{\"pc\":4096,\"word\":0}\n";
    let jalr_report = analyze(&jalr[..], &Config::default());
    assert!(jalr_report.blocks[0].successors.is_empty());
}

#[test]
fn empty_retirement_does_not_charge_pipeline_fill() {
    let report = analyze(&b"{\"pc\":0,\"word\":0}\n"[..], &Config::default());

    assert_eq!(report.pipeline.retired_instructions, 0);
    assert_eq!(report.pipeline.cycles, 0);
}
