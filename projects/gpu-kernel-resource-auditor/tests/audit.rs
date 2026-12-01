use std::io::Write;
use std::process::{Command, Stdio};

fn run(input: &str) -> serde_json::Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gpu-kernel-resource-auditor"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    serde_json::from_slice(&output.stdout).unwrap()
}

const BASE: &str = r#"{"schema_version":1,"kernel":{"name":"copy","registers_per_thread":32,"static_shared_bytes":1024,"dynamic_shared_bytes":0},"launch":{"block":[256,1,1],"grid":[64,1,1]},"device":{"architecture":"generic-sm","max_threads_per_block":1024,"max_block_dimensions":[1024,1024,64],"max_grid_dimensions":[2147483647,65535,65535],"shared_memory_per_block":49152,"registers_per_multiprocessor":65536,"max_threads_per_multiprocessor":2048,"max_blocks_per_multiprocessor":16,"multiprocessor_count":80}}"#;

#[test]
fn accepts_resource_valid_configuration_with_estimate() {
    let result = run(BASE);
    assert_eq!(result["classification"], "accepted");
    assert_eq!(result["occupancy"]["estimated_max_blocks_per_sm"], 8);
    assert!(result["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["certainty"] == "estimate"));
}

#[test]
fn rejects_overflow_and_resource_boundary_violation() {
    let overflow = BASE.replace("[256,1,1]", "[18446744073709551615,2,1]");
    assert_eq!(run(&overflow)["classification"], "rejected");
    let over_shared = BASE.replace(
        "\"dynamic_shared_bytes\":0",
        "\"dynamic_shared_bytes\":50000",
    );
    assert_eq!(run(&over_shared)["classification"], "rejected");
    let at_limit = BASE.replace(
        "\"dynamic_shared_bytes\":0",
        "\"dynamic_shared_bytes\":48128",
    );
    assert_eq!(run(&at_limit)["classification"], "accepted");
}

#[test]
fn rejects_malformed_schema_and_launch_boundary() {
    assert_eq!(run("{\"schema_version\":1}")["classification"], "rejected");
    let over_threads = BASE.replace("[256,1,1]", "[1025,1,1]");
    assert_eq!(run(&over_threads)["classification"], "rejected");
    let at_threads = BASE.replace("[256,1,1]", "[1024,1,1]");
    assert_eq!(run(&at_threads)["classification"], "accepted");
}
