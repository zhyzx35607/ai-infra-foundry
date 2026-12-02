use std::io::Write;
use std::process::{Command, Stdio};

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_moe-token-dispatch-planner")
}

#[test]
fn hand_computed_reroute_has_exact_counts_and_remote_bytes() {
    let input = r#"{
      "tokens":[
        {"source_rank":0,"expert_order":[0,1]},
        {"source_rank":0,"expert_order":[0,1]}
      ],
      "experts":2,"ranks":2,"top_k":1,"capacity_factor":1.0,
      "hidden_size_bytes":16,"expert_ranks":[0,1],"overflow_policy":"reroute"
    }"#;
    let mut child = Command::new(binary())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let metrics = &json["scenarios"][0]["report"]["metrics"];
    assert_eq!(metrics["requested_assignments"], 2);
    assert_eq!(metrics["accepted_assignments"], 2);
    assert_eq!(metrics["rerouted_assignments"], 1);
    assert_eq!(metrics["dropped_assignments"], 0);
    assert_eq!(metrics["padding_waste_slots"], 0);
    assert_eq!(metrics["all_to_all_bytes"], 16);
    assert_eq!(metrics["rank_traffic"][0]["send_bytes"], 16);
    assert_eq!(metrics["rank_traffic"][0]["receive_bytes"], 0);
    assert_eq!(metrics["rank_traffic"][1]["send_bytes"], 0);
    assert_eq!(metrics["rank_traffic"][1]["receive_bytes"], 16);
}

#[test]
fn seeded_sweep_is_byte_stable_and_oversized_trace_is_rejected() {
    let args = [
        "--generate", "--tokens", "120", "--experts", "6", "--ranks", "3", "--top-k", "2",
        "--seed", "991", "--capacity-factors", "0.75,1,1.25", "--placements",
        "identity,reverse,clustered", "--policy", "reroute",
    ];
    let first = Command::new(binary()).args(args).output().unwrap();
    let second = Command::new(binary()).args(args).output().unwrap();
    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);

    let oversized = Command::new(binary())
        .args(["--generate", "--tokens", "100001"])
        .output()
        .unwrap();
    assert!(!oversized.status.success());
    assert!(String::from_utf8_lossy(&oversized.stderr).contains("bounded input error"));
}
