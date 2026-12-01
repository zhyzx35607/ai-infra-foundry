use std::fs;
use std::process::Command;

#[test]
fn cli_writes_byte_identical_seeded_jsonl() {
    let base = std::env::temp_dir().join(format!("kv-trace-{}", std::process::id()));
    fs::create_dir_all(&base).unwrap();
    let model_path = base.join("model.json");
    let workload_path = base.join("workload.json");
    fs::write(
        &model_path,
        r#"{"layers":1,"kv_heads":2,"head_dim":4,"dtype_bytes":2}"#,
    )
    .unwrap();
    fs::write(&workload_path, r#"{"seed":9,"requests":4,"duration_ms":100,"arrival":{"kind":"fixed","interval_ms":10},"prompt":{"distribution":{"kind":"uniform","min":2,"max":4}},"generation":{"distribution":{"kind":"fixed","value":2}}}"#).unwrap();
    let outputs = [base.join("first.jsonl"), base.join("second.jsonl")];
    for output in &outputs {
        let status = Command::new(env!("CARGO_BIN_EXE_kv-cache-trace-synth"))
            .args(["generate", "--model"])
            .arg(&model_path)
            .arg("--workload")
            .arg(&workload_path)
            .args(["--seed", "77", "--capacity-bytes", "100000", "--output"])
            .arg(output)
            .status()
            .unwrap();
        assert!(status.success());
    }
    assert_eq!(
        fs::read(&outputs[0]).unwrap(),
        fs::read(&outputs[1]).unwrap()
    );
    fs::remove_dir_all(base).unwrap();
}
