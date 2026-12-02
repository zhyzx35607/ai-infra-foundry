use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, process::Command};
use tempfile::tempdir;

fn setup() -> (tempfile::TempDir, Vec<u8>, SigningKey) {
    let dir = tempdir().unwrap();
    let payload = b"offline OCI artifact fixture".to_vec();
    let signing = SigningKey::from_bytes(&[7u8; 32]);
    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&payload)));
    let mut envelope = json!({"version":1,"subject":"registry.example/team/image:1.0","payload":{"digest":digest,"size":payload.len()},"signature":{"key_id":"release-key","algorithm":"Ed25519","value":""}});
    let msg = signing_message(&envelope);
    envelope["signature"]["value"] = json!(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        signing.sign(&msg).to_bytes()
    ));
    fs::write(
        dir.path().join("envelope.json"),
        serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    fs::write(dir.path().join("payload.bin"), &payload).unwrap();
    let policy = json!({"trusted_keys":{"release-key":{"algorithm":"Ed25519","public_key":base64::Engine::encode(&base64::engine::general_purpose::STANDARD, signing.verifying_key().to_bytes())}},"allowed_algorithms":["Ed25519"],"allowed_subjects":["registry.example/team/image:1.0"]});
    fs::write(
        dir.path().join("policy.json"),
        serde_json::to_vec(&policy).unwrap(),
    )
    .unwrap();
    (dir, payload, signing)
}

fn signing_message(e: &Value) -> Vec<u8> {
    let mut out = b"oci-signature-envelope-v1\0".to_vec();
    for value in [
        e["signature"]["key_id"].as_str().unwrap(),
        e["signature"]["algorithm"].as_str().unwrap(),
        e["subject"].as_str().unwrap(),
        e["payload"]["digest"].as_str().unwrap(),
    ] {
        out.extend_from_slice(&(value.len() as u32).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    out.extend_from_slice(&(e["payload"]["size"].as_u64().unwrap()).to_be_bytes());
    out
}
fn run(dir: &tempfile::TempDir) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_oci-signature-envelope-verifier"))
        .args([
            "--envelope",
            dir.path().join("envelope.json").to_str().unwrap(),
            "--payload",
            dir.path().join("payload.bin").to_str().unwrap(),
            "--policy",
            dir.path().join("policy.json").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn cli_distinguishes_integrity_signature_authorization_and_parse_results() {
    let (dir, payload, signing) = setup();
    let (status, report) = run(&dir);
    assert_eq!(status, 0);
    assert_eq!(report["accepted"], true);

    fs::write(dir.path().join("payload.bin"), b"modified payload").unwrap();
    let (status, report) = run(&dir);
    assert_eq!(status, 1);
    assert_eq!(report["integrity"], "fail");
    fs::write(dir.path().join("payload.bin"), payload).unwrap();

    let mut envelope: Value =
        serde_json::from_slice(&fs::read(dir.path().join("envelope.json")).unwrap()).unwrap();
    envelope["signature"]["value"] = json!(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        [0u8; 64]
    ));
    fs::write(
        dir.path().join("envelope.json"),
        serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    let (status, report) = run(&dir);
    assert_eq!(status, 1);
    assert_eq!(report["signature"], "fail");

    envelope["signature"]["value"] = json!(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        signing.sign(&signing_message(&envelope)).to_bytes()
    ));
    fs::write(
        dir.path().join("envelope.json"),
        serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    let mut policy: Value =
        serde_json::from_slice(&fs::read(dir.path().join("policy.json")).unwrap()).unwrap();
    policy["trusted_keys"] = json!({});
    fs::write(
        dir.path().join("policy.json"),
        serde_json::to_vec(&policy).unwrap(),
    )
    .unwrap();
    let (status, report) = run(&dir);
    assert_eq!(status, 1);
    assert_eq!(report["authorization"], "fail");

    fs::write(dir.path().join("envelope.json"), b"{bad json").unwrap();
    let (status, report) = run(&dir);
    assert_eq!(status, 2);
    assert_eq!(report["parse"], "fail");
}
