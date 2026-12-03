use serde_json::Value;
use std::process::Command;

#[test]
fn schedule_cli_reports_durable_committed_state_and_truncated_transaction() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/committed_and_truncated.json"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_wal-recovery-simulator"))
        .args([
            fixture,
            "--schedule",
            "--require-fsync",
            "--write-step",
            "1",
            "--fsync-step",
            "1",
        ])
        .output()
        .expect("run WAL simulator CLI");

    assert!(output.status.success());
    let runs: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON schedule output");
    let find = |boundary: &str, after_record: u64| {
        runs.iter()
            .find(|run| {
                run["crash"]["boundary"] == boundary && run["crash"]["after_record"] == after_record
            })
            .expect("requested crash point")
    };

    let append = find("append", 2);
    assert_eq!(append["durability"]["durable_records"], 0);
    assert!(append["recovery"]["state"].as_object().unwrap().is_empty());

    let flushed_commit = find("flush", 2);
    assert_eq!(flushed_commit["recovery"]["state"]["account"], "open");
    assert_eq!(flushed_commit["recovery"]["committed_transactions"][0], 7);

    let final_commit = find("commit", 3);
    assert_eq!(final_commit["recovery"]["state"]["account"], "open");
    assert!(final_commit["recovery"]["durability_violations"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        final_commit["recovery"]["discarded_records"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(final_commit["recovery"]["violations"][0]
        .as_str()
        .unwrap()
        .contains("incomplete transaction 8"));
}
