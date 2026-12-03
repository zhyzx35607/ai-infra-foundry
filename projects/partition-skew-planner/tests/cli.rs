use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run_cli(input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_partition-skew-planner"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("planner binary should start");
    child
        .stdin
        .take()
        .expect("stdin should be piped")
        .write_all(input.as_bytes())
        .expect("scenario input should be written");
    child.wait_with_output().expect("planner should exit")
}

fn scenario_line(trace: &str, counts: &[u32], sample_rate: f64) -> String {
    json!({
        "trace": trace,
        "partition_counts": counts,
        "strategies": ["hash", "greedy"],
        "sample_rate": sample_rate
    })
    .to_string()
}

#[test]
fn cli_outputs_ranked_reproducible_sampled_plans() {
    let trace = [
        ("alpha", 80),
        ("beta", 40),
        ("gamma", 20),
        ("delta", 10),
        ("epsilon", 5),
    ]
    .into_iter()
    .map(|(key, count)| json!({"key": key, "count": count}).to_string())
    .collect::<Vec<_>>()
    .join("\n");
    let scenario = scenario_line(&trace, &[2, 4, 8], 0.5);
    let input = format!("{scenario}\n{scenario}\n");

    let first = run_cli(&input);
    let second = run_cli(&input);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(second.status.success());
    assert_eq!(first.stdout, second.stdout);

    let output = String::from_utf8(first.stdout).unwrap();
    let lines = output.lines().collect::<Vec<_>>();
    assert_eq!(
        lines.len(),
        2,
        "one result array should be emitted per scenario"
    );
    assert_eq!(lines[0], lines[1]);

    let plans: Vec<Value> = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(plans.len(), 6);
    assert!(plans.iter().all(|plan| {
        plan["uncertainty"]["sampled"] == true
            && plan["uncertainty"]["sample_rate"] == 0.5
            && plan["uncertainty"]["unobserved_event_fraction"] == 0.5
    }));
    for pair in plans.windows(2) {
        assert!(
            pair[0]["hot_partition_risk"].as_f64().unwrap()
                <= pair[1]["hot_partition_risk"].as_f64().unwrap()
        );
    }
}

#[test]
fn cli_reports_malformed_records_and_oversized_scenario_lines() {
    let malformed = json!({
        "trace": "{\"key\":\"bad\",\"count\":0}\n",
        "partition_counts": [2]
    })
    .to_string();
    let result = run_cli(&format!("{malformed}\n"));
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("scenario line 1"));

    let oversized = format!("{{\"padding\":\"{}\"}}\n", "x".repeat(1_048_576));
    let result = run_cli(&oversized);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("exceeds byte limit"));
}

#[test]
fn cli_reads_bounded_trace_and_topology_jsonl_files() {
    let output = run_cli(include_str!("../fixtures/scenarios.jsonl"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let lines = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 2);
    let uniform: Vec<Value> = serde_json::from_str(&lines[0]).unwrap();
    let zipf: Vec<Value> = serde_json::from_str(&lines[1]).unwrap();
    let uniform_hash_8 = uniform
        .iter()
        .find(|plan| plan["partitions"] == 8 && plan["strategy"] == "hash")
        .unwrap();
    let zipf_hash_8 = zipf
        .iter()
        .find(|plan| plan["partitions"] == 8 && plan["strategy"] == "hash")
        .unwrap();
    assert!(zipf_hash_8["gini"].as_f64().unwrap() > uniform_hash_8["gini"].as_f64().unwrap());
    assert_eq!(uniform_hash_8["movement_coverage"], 1.0);
    assert_eq!(uniform_hash_8["moved_events"], 0);
    let unobserved_fraction = zipf_hash_8["uncertainty"]["unobserved_event_fraction"]
        .as_f64()
        .unwrap();
    assert!((unobserved_fraction - 0.2).abs() < f64::EPSILON);
}
