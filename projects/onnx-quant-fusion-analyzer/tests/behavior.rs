use std::{fs, process::Command};

fn varint(mut n: u64, out: &mut Vec<u8>) {
    while n >= 0x80 {
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}
fn field_bytes(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
    varint(((field << 3) | 2) as u64, out);
    varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}
fn string(field: u32, s: &str, out: &mut Vec<u8>) {
    field_bytes(field, s.as_bytes(), out);
}
fn node(inputs: &[&str], output: &str, name: &str, op: &str) -> Vec<u8> {
    let mut n = Vec::new();
    for input in inputs {
        string(1, input, &mut n);
    }
    string(2, output, &mut n);
    string(3, name, &mut n);
    string(4, op, &mut n);
    n
}
fn model(fanout: bool) -> Vec<u8> {
    let mut graph = Vec::new();
    field_bytes(
        1,
        &node(&["xq", "sx", "zx"], "x", "dequant_x", "DequantizeLinear"),
        &mut graph,
    );
    field_bytes(
        1,
        &node(&["wq", "sw", "zw"], "w", "dequant_w", "DequantizeLinear"),
        &mut graph,
    );
    field_bytes(1, &node(&["x", "w"], "conv_y", "conv", "Conv"), &mut graph);
    field_bytes(1, &node(&["conv_y"], "y", "relu", "Relu"), &mut graph);
    if fanout {
        field_bytes(
            1,
            &node(&["conv_y"], "side", "side_identity", "Identity"),
            &mut graph,
        );
    }
    string(2, "quant fusion fixture", &mut graph);
    let mut model = Vec::new();
    varint((1 << 3) as u64, &mut model);
    varint(8, &mut model);
    field_bytes(7, &graph, &mut model);
    model
}
fn analyze(fanout: bool) -> serde_json::Value {
    let path = std::env::temp_dir().join(format!(
        "onnx-quant-fusion-{}-{}.onnx",
        std::process::id(),
        fanout
    ));
    fs::write(&path, model(fanout)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_onnx-quant-fusion-analyzer"))
        .arg(&path)
        .output()
        .unwrap();
    let _ = fs::remove_file(path);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn reports_quantized_convolution_activation_fusion_with_source_nodes() {
    let report = analyze(false);
    let matches = report["matches"].as_array().unwrap();
    assert!(matches
        .iter()
        .any(|m| m["strategy"] == "conv_relu" && m["nodes"].as_array().unwrap().len() >= 2));
}

#[test]
fn reports_consumer_fanout_as_a_fusion_blocker() {
    let report = analyze(true);
    assert!(report["blocking_reasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["source_node"] == "conv" && r["reason"].as_str().unwrap().contains("consumer")));
}
