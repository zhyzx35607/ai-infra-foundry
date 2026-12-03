use serde_json::Value;
use std::process::Command;

fn run_comparison() -> String {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/shared-prefix.jsonl"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_paged-kv-cache-simulator"))
        .args([
            "--input",
            fixture,
            "--block-sizes",
            "4,8",
            "--sharing",
            "compare",
        ])
        .output()
        .expect("run simulator CLI");
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("CLI output is UTF-8")
}

fn run_seeded_comparison() -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_paged-kv-cache-simulator"))
        .args([
            "--seed",
            "77",
            "--sequences",
            "12",
            "--capacity-blocks",
            "30",
            "--block-sizes",
            "4,8",
        ])
        .output()
        .expect("run seeded simulator CLI");
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("CLI output is UTF-8")
}

#[test]
fn jsonl_comparison_is_deterministic_and_emits_each_block_policy_pair_in_order() {
    let first = run_comparison();
    assert_eq!(first, run_comparison());

    let reports: Vec<Value> = first
        .lines()
        .map(|line| serde_json::from_str(line).expect("each output line is a JSON report"))
        .collect();
    assert_eq!(reports.len(), 4);

    let expected = [
        (4, "disabled", 1),
        (4, "exact_prefix", 1),
        (8, "disabled", 1),
        (8, "exact_prefix", 2),
    ];
    for (report, (block_tokens, sharing, admitted)) in reports.iter().zip(expected) {
        assert_eq!(report["capacity_blocks"].as_u64(), Some(3));
        assert_eq!(report["workload_sequences"].as_u64(), Some(2));
        assert_eq!(report["block_tokens"].as_u64(), Some(block_tokens));
        assert_eq!(report["sharing"], sharing);
        assert_eq!(report["admitted_sequences"].as_u64(), Some(admitted));
        assert_eq!(report["outcomes"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn seeded_reports_include_replay_inputs_and_are_reproducible() {
    let first = run_seeded_comparison();
    assert_eq!(first, run_seeded_comparison());

    let reports: Vec<Value> = first
        .lines()
        .map(|line| serde_json::from_str(line).expect("each output line is a JSON report"))
        .collect();
    assert_eq!(reports.len(), 4);
    for report in reports {
        assert_eq!(report["seed"].as_u64(), Some(77));
        assert_eq!(report["workload_sequences"].as_u64(), Some(12));
        assert_eq!(report["capacity_blocks"].as_u64(), Some(30));
    }
}
