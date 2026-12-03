use std::fs;
use std::process::Command;

#[test]
fn synthetic_overconfident_trace_has_stable_heldout_report() {
    let input = format!(
        "{}/tests/fixtures/synthetic.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_llm-logprob-calibrator"))
            .args([
                "--input",
                &input,
                "--holdout-fraction",
                "0.35",
                "--bins",
                "5",
                "--adaptive-bins",
                "4",
                "--histogram-bins",
                "128",
            ])
            .output()
            .expect("run evaluator")
    };
    let first = run();
    let second = run();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, second.stdout);
    let report: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["report_version"], 1);
    assert!(report["heldout"]["baseline"]["count"].as_u64().unwrap() > 0);
    assert!(
        report["heldout"]["baseline"]["brier_score"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    assert_eq!(report["isotonic_monotone"], true);
    assert!(!report["by_sequence"].as_object().unwrap().is_empty());
    assert!(!report["by_task"].as_object().unwrap().is_empty());
    let _ = fs::metadata(input).unwrap();
}
