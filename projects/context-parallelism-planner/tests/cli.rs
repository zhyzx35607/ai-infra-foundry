use std::process::Command;

fn run(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_context-parallelism-planner"))
        .args(args)
        .output()
        .expect("CLI launches");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("JSON is UTF-8")
}

#[test]
fn fixture_estimates_scale_and_seeded_sweep_is_identical() {
    let base = "fixtures/base.json";
    let longer = "fixtures/longer.json";
    let more_ranks = "fixtures/more-ranks.json";
    let report: serde_json::Value = serde_json::from_str(&run(&["estimate", base])).unwrap();
    let long: serde_json::Value = serde_json::from_str(&run(&["estimate", longer])).unwrap();
    let ranks: serde_json::Value = serde_json::from_str(&run(&["estimate", more_ranks])).unwrap();
    for estimates in [&long, &ranks] {
        for e in report["estimates"].as_array().unwrap() {
            let other = estimates["estimates"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["strategy"] == e["strategy"])
                .unwrap();
            assert!(
                other["bytes_transferred_per_rank"].as_u64().unwrap()
                    > e["bytes_transferred_per_rank"].as_u64().unwrap()
            );
        }
    }
    let a = run(&["sweep", base, "42", "32"]);
    let b = run(&["sweep", base, "42", "32"]);
    assert_eq!(a, b);
}
