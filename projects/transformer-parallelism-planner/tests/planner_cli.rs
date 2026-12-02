use serde_json::{json, Value};
use std::{
    fs,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT_FILE: AtomicUsize = AtomicUsize::new(0);

fn run(input: &Value) -> Value {
    let path = std::env::temp_dir().join(format!(
        "planner-fixture-{}-{}.json",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&path, serde_json::to_vec(input).unwrap()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_transformer-parallelism-planner"))
        .arg(&path)
        .output()
        .expect("planner CLI starts");
    let _ = fs::remove_file(path);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("valid JSON output")
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/base.json")).unwrap()
}

fn result(output: &Value) -> &Value {
    &output["results"][0]
}

#[test]
fn json_is_deterministic_and_bandwidth_and_pipeline_affect_costs_as_expected() {
    let base = fixture();
    let first = run(&base);
    assert_eq!(first, run(&base));

    let mut slow_link = base.clone();
    slow_link["topology"]["interconnect"]["bandwidth_bytes_per_second"] = json!(10_000_000_000u64);
    let slow = run(&slow_link);
    let fast_cost = result(&first)["communication_cost_seconds"]
        .as_f64()
        .unwrap();
    let slow_cost = result(&slow)["communication_cost_seconds"]
        .as_f64()
        .unwrap();
    assert!(
        slow_cost > fast_cost,
        "lower bandwidth must increase communication cost"
    );

    let mut same_parallelism = base;
    same_parallelism["candidates"][0]["tensor_parallel"] = json!(2);
    let no_pipeline = run(&same_parallelism);
    let mut staged = same_parallelism;
    staged["candidates"][0]["pipeline_parallel"] = json!(2);
    let pipelined = run(&staged);
    assert_eq!(
        result(&no_pipeline)["peak_parameter_bytes_per_rank"],
        result(&pipelined)["peak_parameter_bytes_per_rank"],
        "adding pipeline stages must not reduce the peak parameter memory estimate"
    );
}
