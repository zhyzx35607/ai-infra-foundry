use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}

fn run(policy: &str, manifest: &str) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_oci-signature-verifier"))
        .arg("verify")
        .arg(fixture(policy))
        .arg("--manifest")
        .arg(fixture(manifest))
        .output()
        .expect("run verifier");
    let status = output.status.code().expect("process exit code");
    let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON report: {error}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (status, report)
}

#[test]
fn cli_separates_crypto_validity_from_policy_outcomes() {
    let (exit, report) = run("policy-bundle.json", "image-manifest.json");
    assert_eq!(exit, 0);
    assert_eq!(report["structural_status"], "valid");
    assert_eq!(report["cryptographic_validity"], "valid");
    assert_eq!(report["policy_authorization"], "authorized");

    let (exit, report) = run("policy-bundle-tampered.json", "image-manifest.json");
    assert_eq!(exit, 1);
    assert_eq!(report["cryptographic_validity"], "invalid");
    assert_eq!(report["policy_authorization"], "unauthorized");

    let (exit, report) = run("policy-bundle-expired.json", "image-manifest.json");
    assert_eq!(exit, 1);
    assert_eq!(report["cryptographic_validity"], "valid");
    assert_eq!(report["policy_authorization"], "expired");

    let (exit, report) = run("policy-bundle-unauthorized.json", "image-manifest.json");
    assert_eq!(exit, 1);
    assert_eq!(report["cryptographic_validity"], "valid");
    assert_eq!(report["policy_authorization"], "unauthorized");

    let (exit, report) = run("policy-bundle-expiry-unknown.json", "image-manifest.json");
    assert_eq!(exit, 1);
    assert_eq!(report["cryptographic_validity"], "valid");
    assert_eq!(report["policy_authorization"], "unknown");
}

#[test]
fn cli_marks_invalid_manifest_structure() {
    let (exit, report) = run("policy-bundle.json", "manifest-structurally-invalid.json");
    assert_eq!(exit, 2);
    assert_eq!(report["structural_status"], "structurally_invalid");
    assert_eq!(report["cryptographic_validity"], "unknown");
    assert_eq!(report["policy_authorization"], "unknown");
    assert_eq!(
        report["findings"][0]["code"],
        "manifest.structurally_invalid"
    );
}
