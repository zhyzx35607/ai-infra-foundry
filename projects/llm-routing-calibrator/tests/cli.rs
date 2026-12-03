use std::process::Command;

#[test]
fn seeded_sweep_emits_repeatable_json() {
    let binary = env!("CARGO_BIN_EXE_llm-routing-calibrator");
    let run = || {
        Command::new(binary)
            .args(["sweep", "731", "24"])
            .output()
            .expect("run sweep CLI")
    };

    let first = run();
    let second = run();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(first.stdout, second.stdout);

    let json: serde_json::Value = serde_json::from_slice(&first.stdout).expect("valid JSON");
    assert_eq!(json["seed"], 731);
    assert_eq!(json["results"].as_array().map(Vec::len), Some(3));
}
