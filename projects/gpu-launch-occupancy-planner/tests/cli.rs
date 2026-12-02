use serde_json::Value;
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn fixture_reports_include_expected_selection_and_explanations() {
    for (fixture, expected_name, block, reason) in [
        ("register-bound.json", "register_bound", 128, ""),
        ("shared-bound.json", "shared_bound", 512, ""),
        (
            "launch-bound.json",
            "launch_bound",
            1024,
            "block exceeds max_threads_per_block",
        ),
    ] {
        let source = fs::read_to_string(format!("fixtures/{fixture}")).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_gpu-launch-occupancy-planner"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["kernel"], expected_name);
        let chosen = &report["candidates"][report["ranking"][0].as_u64().unwrap() as usize];
        assert_eq!(chosen["block_size"], block);
        if !reason.is_empty() {
            assert!(report["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|candidate| candidate["rejection_reasons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r == reason)));
        }
        assert_eq!(
            report["summary"]["candidate_count"],
            report["candidates"].as_array().unwrap().len()
        );
    }
}
