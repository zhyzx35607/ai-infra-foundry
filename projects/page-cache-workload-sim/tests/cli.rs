use std::io::Write;
use std::process::{Command, Stdio};

fn run(input: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_page-cache-workload-sim"))
        .arg("-")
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
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn seeded_sweep_is_byte_for_byte_reproducible() {
    let input = r#"{"trace":{"type":"synthetic","kind":"mixed","working_set":20,"accesses":200,"seed":99,"sequential_fraction":0.4},"config":{"cache_pages":8,"readahead_pages":2,"policy":"clock"},"sweep_cache_pages":[2,4],"sweep_policies":["lru","clock"]}"#;
    let first = run(input);
    assert_eq!(first, run(input));
    let result: serde_json::Value = serde_json::from_str(&first).unwrap();
    let sweep = result["sweep"].as_array().unwrap();
    assert_eq!(sweep.len(), 4);
    assert_eq!(sweep[0]["policy"], "lru");
    assert!(
        sweep[0]["metrics"]["prefetched_use_ratio_ppm"]
            .as_u64()
            .unwrap()
            <= 1_000_000
    );
    assert!(sweep[0]["metrics"]["read_amplification_ppm"].is_number());
    assert!(sweep[0]["metrics"]["writeback_events"].is_number());
}
