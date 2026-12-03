use repro_build_attestor::{compare::Classification, Attestation};
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};
use tempfile::tempdir;

const SEED: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

fn project_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_repro-build-attestor"))
}

fn create(spec: &str, artifacts: &str) -> Value {
    let output = cli()
        .args([
            "create",
            "--spec",
            project_path(spec).to_str().unwrap(),
            "--source-root",
            project_path("fixtures/sources").to_str().unwrap(),
            "--artifact-root",
            project_path(artifacts).to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn compare(left: &Value, right: &Value, directory: &std::path::Path, name: &str) -> Classification {
    let left_path = directory.join(format!("{name}-left.json"));
    let right_path = directory.join(format!("{name}-right.json"));
    fs::write(&left_path, serde_json::to_vec(left).unwrap()).unwrap();
    fs::write(&right_path, serde_json::to_vec(right).unwrap()).unwrap();
    let output = cli()
        .args([
            "compare",
            left_path.to_str().unwrap(),
            right_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    match report["classification"].as_str().unwrap() {
        "byte_identical" => Classification::ByteIdentical,
        "metadata_only" => Classification::MetadataOnly,
        "dependency_divergence" => Classification::DependencyDivergence,
        "environment_divergence" => Classification::EnvironmentDivergence,
        "section_divergence" => Classification::SectionDivergence,
        "unexplained_build_difference" => Classification::UnexplainedBuildDifference,
        other => panic!("unknown classification {other}"),
    }
}

#[test]
fn cli_classifies_fixtures_and_rejects_tampered_signatures() {
    let directory = tempdir().unwrap();
    let identical = create("fixtures/spec-identical.json", "fixtures/artifacts");
    let identical_again = create("fixtures/spec-identical.json", "fixtures/artifacts");
    let timestamp = create("fixtures/spec-timestamp-varied.json", "fixtures/artifacts");
    let dependency = create("fixtures/spec-dependency-varied.json", "fixtures/artifacts");
    let environment = create(
        "fixtures/spec-environment-varied.json",
        "fixtures/artifacts",
    );
    let changed_output = create("fixtures/spec-identical.json", "fixtures/artifacts-changed");

    assert_eq!(
        compare(&identical, &identical_again, directory.path(), "identical"),
        Classification::ByteIdentical
    );
    assert_eq!(
        compare(&identical, &timestamp, directory.path(), "timestamp"),
        Classification::ByteIdentical
    );
    assert_eq!(
        compare(&identical, &dependency, directory.path(), "dependency"),
        Classification::DependencyDivergence
    );
    assert_eq!(
        compare(&identical, &environment, directory.path(), "environment"),
        Classification::EnvironmentDivergence
    );
    assert_eq!(
        compare(&identical, &changed_output, directory.path(), "output"),
        Classification::UnexplainedBuildDifference
    );

    let unsigned = directory.path().join("unsigned.json");
    let signed = directory.path().join("signed.json");
    let key = directory.path().join("local-key.hex");
    fs::write(&unsigned, serde_json::to_vec(&identical).unwrap()).unwrap();
    fs::write(&key, SEED).unwrap();
    let sign = cli()
        .args([
            "sign",
            unsigned.to_str().unwrap(),
            "--key",
            key.to_str().unwrap(),
            "--output",
            signed.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sign.status.success(),
        "{}",
        String::from_utf8_lossy(&sign.stderr)
    );
    let verify = cli()
        .args(["verify", signed.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(
        serde_json::from_slice::<Value>(&verify.stdout).unwrap()["valid"]
            .as_bool()
            .unwrap()
    );

    let mut tampered: Attestation = serde_json::from_slice(&fs::read(&signed).unwrap()).unwrap();
    let signature = tampered.signature.as_mut().unwrap();
    let replacement = if &signature.value[..2] == "00" {
        "01"
    } else {
        "00"
    };
    signature.value.replace_range(0..2, replacement);
    let tampered_path = directory.path().join("tampered.json");
    fs::write(&tampered_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
    let verify = cli()
        .args(["verify", tampered_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!verify.status.success());
    assert!(String::from_utf8_lossy(&verify.stderr).contains("signature verification failed"));

    let exported = cli()
        .args(["export", signed.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(exported.status.success());
    let compact = String::from_utf8(exported.stdout).unwrap();
    assert!(compact.trim_start().starts_with("{\"schema_version\""));
}
