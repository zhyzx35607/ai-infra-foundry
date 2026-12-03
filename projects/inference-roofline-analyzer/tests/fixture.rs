use inference_roofline_analyzer::{analyze, Bottleneck, Workload};
use std::io::Write;
use std::process::{Command, Stdio};

const FIXTURE: &str = include_str!("../fixtures/hand-calculated.json");

#[test]
fn hand_calculated_fixture_matches_operation_and_layer_totals() {
    let workload: Workload = serde_json::from_str(FIXTURE).unwrap();
    let report = analyze(&workload).unwrap();
    let layer = &report.layers[0];

    // Attention: 144 FLOPs; 32 activation + 96 weights + 24 KV read + 8 KV write bytes.
    let attention = &layer.operations[0];
    assert_eq!(attention.name, "attention");
    assert_eq!(attention.flops, 144);
    assert_eq!(attention.activation_bytes, 32);
    assert_eq!(attention.weight_bytes, 96);
    assert_eq!(attention.kv_cache_read_bytes, 24);
    assert_eq!(attention.kv_cache_write_bytes, 8);
    assert_eq!(attention.total_bytes, 160);

    // Two dense 4x8 MLP matrices: 128 FLOPs, 128 weight bytes, and 48 activation bytes.
    let mlp = &layer.operations[1];
    assert_eq!(mlp.name, "mlp");
    assert_eq!(mlp.flops, 128);
    assert_eq!(mlp.activation_bytes, 48);
    assert_eq!(mlp.weight_bytes, 128);
    assert_eq!(mlp.total_bytes, 176);

    // Four normalized F16 elements: five FLOPs each and one read plus one write.
    let normalization = &layer.operations[2];
    assert_eq!(normalization.name, "normalization");
    assert_eq!(normalization.flops, 20);
    assert_eq!(normalization.activation_bytes, 16);
    assert_eq!(normalization.total_bytes, 16);

    assert_eq!(layer.flops, 292);
    assert_eq!(layer.total_bytes, 352);
    assert_eq!(report.total_flops, 292);
    assert_eq!(report.total_bytes, 352);
    assert_eq!(report.model_weight_bytes, 224);
    assert_eq!(report.kv_cache_capacity_bytes, 24);
    assert_eq!(report.resident_bytes, 248);
    assert_eq!(report.bottleneck, Bottleneck::BandwidthBound);
    assert!((report.estimated_time_seconds - 3.52).abs() < 1e-12);
}

#[test]
fn cli_reads_fixture_from_stdin_and_emits_machine_readable_report() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_inference-roofline-analyzer"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(FIXTURE.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["total_flops"], 292);
    assert_eq!(report["total_bytes"], 352);
    assert_eq!(
        report["layers"][0]["operations"].as_array().unwrap().len(),
        3
    );
}
