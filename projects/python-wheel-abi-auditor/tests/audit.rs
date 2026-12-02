use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use python_wheel_abi_auditor::{audit_path, evaluate_targets, Limits, Target};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    sync::atomic::{AtomicUsize, Ordering},
};
use zip::{write::SimpleFileOptions, ZipWriter};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn wheel(filename: &str, extra: Option<(&str, &[u8])>) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wheel-abi-audit-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(filename);
    let file = fs::File::create(&path).unwrap();
    let mut zip = ZipWriter::new(file);
    let mut members = vec![
        ("demo.py".to_owned(), b"value = 1".to_vec()),
        (
            "demo-1.0.dist-info/METADATA".to_owned(),
            b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n".to_vec(),
        ),
        (
            "demo-1.0.dist-info/WHEEL".to_owned(),
            b"Wheel-Version: 1.0\nRoot-Is-Purelib: false\nTag: cp312-cp312-manylinux_2_17_x86_64\n"
                .to_vec(),
        ),
    ];
    if let Some((name, data)) = extra {
        members.push((name.to_owned(), data.to_vec()));
    }
    let mut record = String::new();
    for (name, data) in &members {
        let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(data));
        record.push_str(&format!("{name},sha256={digest},{}\n", data.len()));
    }
    record.push_str("demo-1.0.dist-info/RECORD,,\n");
    members.push(("demo-1.0.dist-info/RECORD".to_owned(), record.into_bytes()));
    for (name, data) in members {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(&data).unwrap();
    }
    zip.finish().unwrap();
    path
}

#[test]
fn evaluates_target_matrix_and_inventory_with_uncertainty() {
    let path = wheel(
        "demo-1.0-cp312-cp312-manylinux_2_17_x86_64.whl",
        Some(("demo.cpython-312-x86_64-linux-gnu.so", b"native")),
    );
    let mut report = audit_path(&path, &Limits::default()).unwrap();
    evaluate_targets(
        &mut report,
        &[
            Target {
                python: "cp312".into(),
                abi: "cp312".into(),
                platform: "manylinux_2_17_x86_64".into(),
            },
            Target {
                python: "cp311".into(),
                abi: "cp311".into(),
                platform: "manylinux_2_17_x86_64".into(),
            },
        ],
    );
    assert!(
        report
            .targets
            .iter()
            .find(|item| item.target.python == "cp312")
            .unwrap()
            .compatible
    );
    assert!(
        !report
            .targets
            .iter()
            .find(|item| item.target.python == "cp311")
            .unwrap()
            .compatible
    );
    assert_eq!(
        report.native_extensions[0].assessment,
        "interpreter_abi_suffix"
    );
    fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn distinguishes_uncertain_and_definite_native_abi_conflicts() {
    let uncertain_path = wheel(
        "demo-1.0-cp312-cp312-manylinux_2_17_x86_64.whl",
        Some(("demo.so", b"native")),
    );
    let uncertain = audit_path(&uncertain_path, &Limits::default()).unwrap();
    assert_eq!(uncertain.native_extensions[0].assessment, "abi_uncertain");

    let conflict_path = wheel(
        "demo-1.0-cp311-cp311-manylinux_2_17_x86_64.whl",
        Some(("demo.cpython-312-x86_64-linux-gnu.so", b"native")),
    );
    let conflict = audit_path(&conflict_path, &Limits::default()).unwrap();
    assert_eq!(
        conflict.native_extensions[0].assessment,
        "definite_tag_conflict"
    );
    assert!(conflict
        .findings
        .iter()
        .any(|finding| finding.code == "native_extension_tag_conflict"));

    fs::remove_dir_all(uncertain_path.parent().unwrap()).unwrap();
    fs::remove_dir_all(conflict_path.parent().unwrap()).unwrap();
}

#[test]
fn rejects_traversal_and_enforces_actual_member_limit() {
    let unsafe_path = wheel(
        "demo-1.0-cp312-cp312-manylinux_2_17_x86_64.whl",
        Some(("../escape", b"x")),
    );
    let unsafe_report = audit_path(&unsafe_path, &Limits::default()).unwrap();
    assert!(unsafe_report
        .findings
        .iter()
        .any(|finding| finding.code == "unsafe_path"));

    let large_path = wheel(
        "demo-1.0-cp312-cp312-manylinux_2_17_x86_64.whl",
        Some(("payload", b"oversized")),
    );
    let limited = audit_path(
        &large_path,
        &Limits {
            member_bytes: 4,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(limited
        .findings
        .iter()
        .any(|finding| finding.code == "uncompressed_limit"));
    fs::remove_dir_all(unsafe_path.parent().unwrap()).unwrap();
    fs::remove_dir_all(large_path.parent().unwrap()).unwrap();
}

#[test]
fn cli_emits_deterministic_target_findings_and_rejects_unsafe_input() {
    let path = wheel("demo-1.0-cp312-cp312-manylinux_2_17_x86_64.whl", None);
    let matrix = path.parent().unwrap().join("targets.json");
    fs::write(
        &matrix,
        r#"[{"python":"cp311","abi":"cp311","platform":"manylinux_2_17_x86_64"}]"#,
    )
    .unwrap();
    let run = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_python-wheel-abi-auditor"))
            .arg(&path)
            .arg("--target-matrix")
            .arg(&matrix)
            .output()
            .unwrap()
    };
    let first = run();
    let second = run();
    assert_eq!(first.status.code(), Some(1));
    assert_eq!(first.stdout, second.stdout);
    let json: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(json["targets"][0]["compatible"], false);

    let valid_path = wheel("demo-1.0-cp312-cp312-manylinux_2_17_x86_64.whl", None);
    let valid = std::process::Command::new(env!("CARGO_BIN_EXE_python-wheel-abi-auditor"))
        .arg(&valid_path)
        .arg("--target-matrix")
        .arg(&matrix)
        .output()
        .unwrap();
    assert_eq!(valid.status.code(), Some(1));
    let matching_matrix = path.parent().unwrap().join("matching-target.json");
    fs::write(
        &matching_matrix,
        r#"[{"python":"cp312","abi":"cp312","platform":"manylinux_2_17_x86_64"}]"#,
    )
    .unwrap();
    let valid_target = std::process::Command::new(env!("CARGO_BIN_EXE_python-wheel-abi-auditor"))
        .arg(&valid_path)
        .arg("--target-matrix")
        .arg(&matching_matrix)
        .output()
        .unwrap();
    assert_eq!(valid_target.status.code(), Some(0));
    let oversized = std::process::Command::new(env!("CARGO_BIN_EXE_python-wheel-abi-auditor"))
        .arg(&valid_path)
        .arg("--max-member")
        .arg("4")
        .output()
        .unwrap();
    assert_eq!(oversized.status.code(), Some(1));
    let oversized_json: serde_json::Value = serde_json::from_slice(&oversized.stdout).unwrap();
    assert!(oversized_json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["code"] == "uncompressed_limit"));

    let mismatch_path = wheel("demo-1.0-cp311-cp311-manylinux_2_17_x86_64.whl", None);
    let mismatch = std::process::Command::new(env!("CARGO_BIN_EXE_python-wheel-abi-auditor"))
        .arg(&mismatch_path)
        .output()
        .unwrap();
    let mismatch_json: serde_json::Value = serde_json::from_slice(&mismatch.stdout).unwrap();
    assert!(mismatch_json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["code"] == "tag_mismatch"));

    let unsafe_path = wheel(
        "demo-1.0-cp312-cp312-manylinux_2_17_x86_64.whl",
        Some(("../escape", b"x")),
    );
    let rejected = std::process::Command::new(env!("CARGO_BIN_EXE_python-wheel-abi-auditor"))
        .arg(&unsafe_path)
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(1));
    let rejected_json: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert!(rejected_json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["code"] == "unsafe_path"));
    fs::remove_dir_all(path.parent().unwrap()).unwrap();
    fs::remove_dir_all(unsafe_path.parent().unwrap()).unwrap();
    fs::remove_dir_all(valid_path.parent().unwrap()).unwrap();
    fs::remove_dir_all(mismatch_path.parent().unwrap()).unwrap();
}
