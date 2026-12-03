use serde_json::Value;
use std::process::Command;

#[test]
fn wrapped_lossy_fixture_decodes_typed_events_and_diagnostics_as_jsonl() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/wrapped-lossy-ring.bin"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_ebpf-event-decoder"))
        .args(["decode", fixture, "--json"])
        .output()
        .expect("run decoder CLI");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = String::from_utf8(output.stdout)
        .expect("JSONL output is UTF-8")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("each line is JSON"))
        .collect::<Vec<_>>();
    let events = records
        .iter()
        .filter(|record| record["record"] == "event")
        .collect::<Vec<_>>();
    let kinds = events
        .iter()
        .map(|record| record["data"]["event"]["type"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["process", "syscall", "network"]);

    let diagnostics = records
        .iter()
        .filter(|record| record["record"] == "diagnostic")
        .map(|record| record["data"]["kind"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(diagnostics.contains(&"discarded"));
    assert!(diagnostics.contains(&"sequence_gap"));
    assert!(diagnostics.contains(&"busy_pending"));

    let inspected = Command::new(env!("CARGO_BIN_EXE_ebpf-event-decoder"))
        .args(["inspect", fixture, "--json"])
        .output()
        .expect("run malformed-stream inspection");
    assert!(
        inspected.status.success(),
        "{}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    let inspection_records = String::from_utf8(inspected.stdout)
        .expect("inspection output is UTF-8")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("each line is JSON"))
        .collect::<Vec<_>>();
    assert!(!inspection_records.is_empty());
    assert!(inspection_records
        .iter()
        .all(|record| record["record"] == "diagnostic"));
}

#[test]
fn summarize_reports_event_and_loss_diagnostic_counts() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/wrapped-lossy-ring.bin"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_ebpf-event-decoder"))
        .args(["summarize", fixture])
        .output()
        .expect("run decoder CLI");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let summary: Value = serde_json::from_slice(&output.stdout).expect("summary JSONL");
    assert_eq!(summary["events"], 3);
    assert_eq!(summary["diagnostic_kinds"]["discarded"], 1);
}
