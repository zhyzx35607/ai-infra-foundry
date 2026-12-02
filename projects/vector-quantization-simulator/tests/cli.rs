use std::{fs, process::Command};

#[test]
fn eval_command_reads_fixture_and_emits_metrics() {
    let root = std::env::temp_dir().join(format!(
        "vector-quantization-simulator-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let config = root.join("config.json");
    fs::write(&config, r#"{"kind":"scalar","bits":8}"#).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_vector-quantization-simulator"))
        .args([
            "eval",
            "../../projects/vector-quantization-simulator/fixtures/seeded-dataset.json",
        ])
        .arg(&config)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(&root);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metrics: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(metrics["quantizer"]["kind"], "scalar");
    assert!(metrics["mean_squared_error"].as_f64().unwrap().is_finite());
    assert!(metrics["estimated_bytes"].as_u64().unwrap() > 0);
}
