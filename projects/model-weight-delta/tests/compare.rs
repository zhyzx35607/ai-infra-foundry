use model_weight_delta::{Options, compare, open_artifact};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs::File, io::Write, path::Path};

fn write_tensor(path: &Path, dtype: &str, shape: &[u64], bytes: &[u8]) {
    let mut header = BTreeMap::new();
    header.insert(
        "weight",
        json!({"dtype": dtype, "shape": shape, "data_offsets": [0, bytes.len()]}),
    );
    let mut encoded = serde_json::to_vec(&header).unwrap();
    while !encoded.len().is_multiple_of(8) {
        encoded.push(b' ');
    }
    let mut file = File::create(path).unwrap();
    file.write_all(&(encoded.len() as u64).to_le_bytes())
        .unwrap();
    file.write_all(&encoded).unwrap();
    file.write_all(bytes).unwrap();
}

fn options() -> Options {
    Options {
        memory_limit_bytes: 1024,
        max_elements: 100,
        filter: None,
        absolute_tolerance: 0.0,
        relative_tolerance: 0.0,
    }
}

#[test]
fn exact_identical_and_controlled_delta_reports() {
    let root = std::env::temp_dir().join(format!("weight-delta-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let a = root.join("a.safetensors");
    let b = root.join("b.safetensors");
    let original = [1.0_f32, 2.0, 3.0];
    let perturbed = [1.0_f32, 2.5, 3.0];
    write_tensor(
        &a,
        "F32",
        &[3],
        &original
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    write_tensor(
        &b,
        "F32",
        &[3],
        &original
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    let report = compare(
        &open_artifact(&a).unwrap(),
        &open_artifact(&b).unwrap(),
        &options(),
    )
    .unwrap();
    let value = serde_json::to_value(report).unwrap();
    assert_eq!(value["tensors"][0]["status"], "compared");
    assert_eq!(
        value["tensors"][0]["stats"],
        json!({
            "elements": 3, "max_absolute_error": 0.0, "mean_absolute_error": 0.0,
            "max_relative_error": 0.0, "changed_elements": 0, "changed_fraction": 0.0,
            "min_before": 1.0, "max_before": 3.0, "min_after": 1.0, "max_after": 3.0,
            "non_finite_values": 0
        })
    );
    write_tensor(
        &b,
        "F32",
        &[3],
        &perturbed
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    let value = serde_json::to_value(
        compare(
            &open_artifact(&a).unwrap(),
            &open_artifact(&b).unwrap(),
            &options(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(value["tensors"][0]["stats"]["max_absolute_error"], 0.5);
    assert_eq!(
        value["tensors"][0]["stats"]["mean_absolute_error"],
        0.5 / 3.0
    );
    assert_eq!(value["tensors"][0]["stats"]["changed_elements"], 1);
    assert_eq!(value["tensors"][0]["stats"]["changed_fraction"], 1.0 / 3.0);
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_model-weight-delta"))
        .arg(&a)
        .arg(&b)
        .arg("--filter")
        .arg("weight")
        .output()
        .unwrap();
    assert!(cli.status.success());
    let cli_report: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli_report["tensors"][0]["name"], "weight");
    assert_eq!(cli_report["tensors"][0]["stats"]["changed_elements"], 1);
    assert_eq!(cli_report["missing"], json!([]));
    assert_eq!(cli_report["added"], json!([]));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn diagnoses_incompatibility_non_finite_limits_and_malformed_offsets() {
    let root = std::env::temp_dir().join(format!("weight-delta-cases-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let a = root.join("a.safetensors");
    let b = root.join("b.safetensors");
    write_tensor(&a, "F32", &[2], &[0; 8]);
    write_tensor(&b, "F32", &[1, 2], &[0; 8]);
    let value = serde_json::to_value(
        compare(
            &open_artifact(&a).unwrap(),
            &open_artifact(&b).unwrap(),
            &options(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(value["tensors"][0]["status"], "incompatible");
    let mut limited = options();
    limited.max_elements = 1;
    write_tensor(&b, "F32", &[2], &[0; 8]);
    let value = serde_json::to_value(
        compare(
            &open_artifact(&a).unwrap(),
            &open_artifact(&b).unwrap(),
            &limited,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(value["tensors"][0]["status"], "limit_exceeded");
    let mut tiny = options();
    tiny.memory_limit_bytes = 7;
    let value = serde_json::to_value(
        compare(
            &open_artifact(&a).unwrap(),
            &open_artifact(&b).unwrap(),
            &tiny,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(value["tensors"][0]["status"], "limit_exceeded");
    let nan = f32::NAN.to_le_bytes();
    write_tensor(&b, "F32", &[2], &[nan.as_slice(), &[0; 4]].concat());
    let value = serde_json::to_value(
        compare(
            &open_artifact(&a).unwrap(),
            &open_artifact(&b).unwrap(),
            &options(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(value["tensors"][0]["status"], "non_finite");
    let malformed = root.join("bad.safetensors");
    write_tensor(&malformed, "F32", &[2], &[0; 8]);
    let mut bytes = std::fs::read(&malformed).unwrap();
    let header_len = u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize;
    let mut header: Value = serde_json::from_slice(&bytes[8..8 + header_len]).unwrap();
    header["weight"]["data_offsets"] = json!([0, 4]);
    let mut encoded = serde_json::to_vec(&header).unwrap();
    while !encoded.len().is_multiple_of(8) {
        encoded.push(b' ');
    }
    bytes.clear();
    bytes.extend_from_slice(&(encoded.len() as u64).to_le_bytes());
    bytes.extend(encoded);
    bytes.extend_from_slice(&[0; 8]);
    std::fs::write(&malformed, bytes).unwrap();
    assert!(open_artifact(malformed).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
