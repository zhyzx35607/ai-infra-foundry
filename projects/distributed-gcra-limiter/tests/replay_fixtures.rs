use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

fn run_cli(args: &[&str], input: &[u8]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gcra-replay"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start replay CLI");
    child
        .stdin
        .as_mut()
        .expect("piped stdin")
        .write_all(input)
        .expect("write fixture");
    let output = child.wait_with_output().expect("wait for replay CLI");
    assert!(
        output.status.success(),
        "replay CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 JSONL output")
}

fn records(output: &str) -> Vec<Value> {
    output
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid JSON output row"))
        .collect()
}

#[test]
fn seeded_single_and_skewed_replays_have_repeatable_decisions() {
    let single_fixture = include_bytes!("../fixtures/single-shard.jsonl");
    let single_args = ["single", "10", "3"];
    let single_first = run_cli(&single_args, single_fixture);
    assert_eq!(single_first, run_cli(&single_args, single_fixture));
    let single_rows = records(&single_first);
    let decisions = &single_rows[..4];
    assert_eq!(
        decisions
            .iter()
            .map(|row| row["allowed"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        vec![true, true, false, true]
    );
    assert_eq!(
        decisions
            .iter()
            .map(|row| row["retry_after_ns"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![0, 0, 100_000_000, 0]
    );
    assert_eq!(single_rows[4]["admitted"], 3);
    assert_eq!(single_rows[4]["rejected"], 1);

    let hierarchy_fixture = concat!(
        "{\"version\":1,\"key\":\"org/team/user-7\",\"timestamp_ns\":0,\"limits\":[",
        "{\"key\":\"org\",\"rate_per_second\":10,\"burst\":1},",
        "{\"key\":\"org/team\",\"rate_per_second\":10,\"burst\":2}]}\n",
        "{\"version\":1,\"key\":\"org/team/user-7\",\"timestamp_ns\":0,\"limits\":[",
        "{\"key\":\"org\",\"rate_per_second\":10,\"burst\":1},",
        "{\"key\":\"org/team\",\"rate_per_second\":10,\"burst\":2}]}\n",
    );
    let hierarchy_rows = records(&run_cli(&single_args, hierarchy_fixture.as_bytes()));
    assert_eq!(hierarchy_rows[0]["allowed"], true);
    assert_eq!(hierarchy_rows[0]["state_tats_ns"]["org"], 100_000_000);
    assert_eq!(hierarchy_rows[1]["allowed"], false);
    assert_eq!(hierarchy_rows[1]["limiting_key"], "org");
    assert_eq!(hierarchy_rows[1]["retry_after_ns"], 100_000_000);
    assert_eq!(hierarchy_rows[1]["state_tats_ns"]["org"], 100_000_000);

    let skewed_fixture = include_bytes!("../fixtures/skewed-multi-shard.jsonl");
    let simulation_args = [
        "simulate",
        "1000000000",
        "1",
        "2",
        "2",
        "1",
        "round-robin",
        "9,-9",
    ];
    let simulation_first = run_cli(&simulation_args, skewed_fixture);
    assert_eq!(simulation_first, run_cli(&simulation_args, skewed_fixture));
    let simulation_rows = records(&simulation_first);
    let decisions = &simulation_rows[..5];
    assert_eq!(
        decisions
            .iter()
            .map(|row| row["allowed"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        vec![true, true, false, true, true]
    );
    assert_eq!(
        decisions
            .iter()
            .map(|row| row["divergent"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        vec![false, true, false, false, false]
    );
    assert_eq!(
        decisions
            .iter()
            .map(|row| row["shard_disagreements"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![0, 1, 0, 0, 0]
    );
    assert_eq!(decisions[0]["state_tat_ns"], 2);
    assert_eq!(simulation_rows[5]["divergent_requests"], 1);
    assert_eq!(simulation_rows[5]["shard_decision_disagreements"], 1);
    assert_eq!(simulation_rows[5]["total_shard_admissions"], 7);
}
