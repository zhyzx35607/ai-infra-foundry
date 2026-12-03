use serde_json::Value;
use std::process::Command;

fn run_fixture() -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_onnx-shape-inference"))
        .args([
            "infer",
            concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/cli_statuses.json"),
            "--json",
        ])
        .output()
        .expect("run shape inference CLI")
}

#[test]
fn cli_emits_stable_json_with_all_shape_statuses_and_constraint_sources() {
    let first = run_fixture();
    let second = run_fixture();
    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);
    assert!(first.stdout.ends_with(b"\n"));

    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["graph"]["ir_version"], 1);
    assert_eq!(report["value_status"]["fixed_transpose"], "proven");
    assert_eq!(report["value_status"]["sum"], "conditional");
    assert_eq!(report["value_status"]["unknown_transpose"], "unknown");
    assert!(report["graph"]["value_info"]["unknown_transpose"]["shape"].is_null());
    assert_eq!(
        report["unresolved_constraints"][0]["provenance"]["node"],
        "symbolic_add"
    );
}
