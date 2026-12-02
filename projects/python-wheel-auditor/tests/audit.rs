use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use std::{
    fs,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
use zip::{write::SimpleFileOptions, ZipWriter};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn wheel(members: &[(&str, &[u8])]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wheel-audit-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("demo-1.0-py3-none-any.whl");
    let file = fs::File::create(&path).unwrap();
    let mut zip = ZipWriter::new(file);
    for (name, contents) in members {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zip, contents).unwrap();
    }
    zip.finish().unwrap();
    path
}

fn valid_members(payload: &[u8]) -> Vec<(String, Vec<u8>)> {
    let dist = "demo-1.0.dist-info";
    let metadata = b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n".to_vec();
    let wheel =
        b"Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n".to_vec();
    let mut rows = Vec::new();
    for (name, data) in [
        ("demo.py", b"# module".to_vec()),
        (
            &format!("{dist}/entry_points.txt"),
            b"[console_scripts]\ndemo = demo:main\n".to_vec(),
        ),
        ("scripts/setup.py", payload.to_vec()),
        (&format!("{dist}/METADATA"), metadata.clone()),
        (&format!("{dist}/WHEEL"), wheel.clone()),
    ] {
        let hash = URL_SAFE_NO_PAD.encode(Sha256::digest(&data));
        rows.push(format!("{name},sha256={hash},{}\n", data.len()));
    }
    rows.push(format!("{dist}/RECORD,,\n"));
    vec![
        ("demo.py".into(), b"# module".to_vec()),
        (
            format!("{dist}/entry_points.txt"),
            b"[console_scripts]\ndemo = demo:main\n".to_vec(),
        ),
        ("scripts/setup.py".into(), payload.to_vec()),
        (format!("{dist}/METADATA"), metadata),
        (format!("{dist}/WHEEL"), wheel),
        (format!("{dist}/RECORD"), rows.concat().into_bytes()),
    ]
}

fn write_valid(payload: &[u8]) -> std::path::PathBuf {
    let members = valid_members(payload);
    let borrowed: Vec<_> = members
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    wheel(&borrowed)
}

#[test]
fn validates_record_and_bounds_decompression() {
    let good = write_valid(b"print('ok')");
    let report = python_wheel_auditor::audit_path(&good, &Default::default()).unwrap();
    assert!(report.valid, "{:#?}", report.findings);
    assert!(report.findings.iter().any(|f| f.code == "script_member"));
    assert_eq!(report.top_level_modules, vec!["demo"]);
    assert_eq!(report.entry_points, vec!["demo=demo:main"]);
    let bounded = python_wheel_auditor::audit_path(
        &good,
        &python_wheel_auditor::Limits {
            member_bytes: 2,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(bounded
        .findings
        .iter()
        .any(|f| f.code == "uncompressed_limit"));
    fs::remove_file(good).unwrap();

    let mut bad = valid_members(b"changed");
    bad[5].1 = bad[5]
        .1
        .iter()
        .map(|b| if *b == b'7' { b'8' } else { *b })
        .collect();
    let borrowed: Vec<_> = bad
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    let path = wheel(&borrowed);
    let report = python_wheel_auditor::audit_path(&path, &Default::default()).unwrap();
    assert!(report
        .findings
        .iter()
        .any(|f| f.code.starts_with("record_")));
    fs::remove_file(path).unwrap();
}

#[test]
fn reports_unsafe_paths_and_script_members_and_cli_statuses() {
    let path = write_valid(b"payload");
    let output = Command::new(env!("CARGO_BIN_EXE_python-wheel-auditor"))
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["valid"], true);
    assert!(report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["code"] == "script_member"));
    let unsafe_path = wheel(&[("../escape", b"x"), ("demo-1.0.dist-info/METADATA", b"Name: demo\n"), ("demo-1.0.dist-info/WHEEL", b"Wheel-Version: 1.0\nTag: py3-none-any\n"), ("demo-1.0.dist-info/RECORD", b"../escape,,\ndemo-1.0.dist-info/METADATA,,\ndemo-1.0.dist-info/WHEEL,,\ndemo-1.0.dist-info/RECORD,,\n")]);
    let report = python_wheel_auditor::audit_path(&unsafe_path, &Default::default()).unwrap();
    assert!(report.findings.iter().any(|f| f.code == "unsafe_path"));

    let limited = Command::new(env!("CARGO_BIN_EXE_python-wheel-auditor"))
        .arg(&path)
        .arg("--max-entries")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(limited.status.code(), Some(1));
    let missing = Command::new(env!("CARGO_BIN_EXE_python-wheel-auditor"))
        .arg(path.with_extension("missing"))
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let report: serde_json::Value = serde_json::from_slice(&missing.stdout).unwrap();
    assert_eq!(report["valid"], false);
    assert_eq!(report["findings"][0]["code"], "archive_error");
    fs::remove_file(path).unwrap();
    fs::remove_file(unsafe_path).unwrap();
}

#[test]
fn rejects_incomplete_metadata_and_malformed_record_rows() {
    let path = wheel(&[
        ("demo-1.0.dist-info/METADATA", b"Name: demo\n"),
        (
            "demo-1.0.dist-info/WHEEL",
            b"Wheel-Version: 1.0\nTag: py3-none-any\n",
        ),
        (
            "demo-1.0.dist-info/RECORD",
            b"demo-1.0.dist-info/METADATA,\n",
        ),
    ]);
    let report = python_wheel_auditor::audit_path(&path, &Default::default()).unwrap();
    assert!(report.findings.iter().any(|f| f.code == "metadata_headers"));
    assert!(report.findings.iter().any(|f| f.code == "record_csv"));
    fs::remove_file(path).unwrap();
}

#[test]
fn directory_scan_json_is_stable_and_includes_each_wheel() {
    let path = write_valid(b"scan");
    let dir = path.parent().unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_python-wheel-auditor"))
            .arg(dir)
            .output()
            .unwrap()
    };
    let first = run();
    let second = run();
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(first.stdout, second.stdout);
    let json: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reports_central_directory_metadata_and_executable_evidence() {
    let path = write_valid(b"#!/bin/sh\necho risky\n");
    let bounded = python_wheel_auditor::audit_path(
        &path,
        &python_wheel_auditor::Limits {
            max_central_directory_bytes: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(bounded
        .findings
        .iter()
        .any(|f| f.code == "central_directory_limit"));

    let report = python_wheel_auditor::audit_path(&path, &Default::default()).unwrap();
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "executable_content" && f.path.as_deref() == Some("scripts/setup.py")));
    let mut members = valid_members(b"ok");
    let record = String::from_utf8(members[5].1.clone())
        .unwrap()
        .replace("sha256=", "sha256=bad");
    members[5].1 = record.into_bytes();
    members[4].1 = b"Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: badtag\n".to_vec();
    let borrowed: Vec<_> = members
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    let bad = wheel(&borrowed);
    let report = python_wheel_auditor::audit_path(&bad, &Default::default()).unwrap();
    let record_finding = report
        .findings
        .iter()
        .find(|f| f.code == "record_hash")
        .unwrap();
    assert!(record_finding
        .evidence
        .as_deref()
        .unwrap()
        .contains("RECORD row"));
    let finding = report
        .findings
        .iter()
        .find(|f| f.code == "wheel_tag_syntax")
        .unwrap();
    assert!(finding.evidence.as_deref().unwrap().contains("line 3"));
    fs::remove_dir_all(path.parent().unwrap()).unwrap();
    fs::remove_dir_all(bad.parent().unwrap()).unwrap();
}

#[test]
fn rejects_entry_points_to_unshipped_modules_and_accepts_json_flag() {
    let path = wheel(&[
        ("demo.py", b"def main(): pass"),
        ("demo-1.0.dist-info/METADATA", b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n"),
        ("demo-1.0.dist-info/WHEEL", b"Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n"),
        ("demo-1.0.dist-info/entry_points.txt", b"[console_scripts]\ncli = absent.cli:main\n"),
        ("demo-1.0.dist-info/RECORD", b"demo.py,,\ndemo-1.0.dist-info/METADATA,,\ndemo-1.0.dist-info/WHEEL,,\ndemo-1.0.dist-info/entry_points.txt,,\ndemo-1.0.dist-info/RECORD,,\n"),
    ]);
    let report = python_wheel_auditor::audit_path(&path, &Default::default()).unwrap();
    let finding = report
        .findings
        .iter()
        .find(|f| f.code == "missing_declared_module")
        .unwrap();
    assert_eq!(
        finding.path.as_deref(),
        Some("demo-1.0.dist-info/entry_points.txt")
    );
    assert!(finding.evidence.as_deref().unwrap().contains("absent.cli"));
    let output = Command::new(env!("CARGO_BIN_EXE_python-wheel-auditor"))
        .arg(&path)
        .arg("--format")
        .arg("json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(serde_json::from_slice::<serde_json::Value>(&output.stdout).is_ok());
    fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
