use rustls_pki_types::CertificateDer;
use std::{fs, path::Path, process::Command};
use tls_chain_policy_auditor::{audit, load_bundle, parse_bundle, Limits};
fn cert(name: &str) -> CertificateDer<'static> {
    let (mut certs, _) = load_bundle(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name),
        &Limits::default(),
    )
    .unwrap();
    certs.remove(0)
}
#[test]
fn verifies_policy_failures_and_explicit_trust() {
    let limits = Limits::default();
    let root = cert("root.crt");
    let good = audit(
        cert("leaf.crt"),
        vec![],
        vec![root.clone()],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert!(good.valid, "{good:?}");
    assert_eq!(good.certificates.len(), 2);
    assert_eq!(good.chain.last().unwrap(), &good.certificates[1]);
    let bad_host = audit(
        cert("leaf.crt"),
        vec![],
        vec![root.clone()],
        "wrong.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(bad_host.findings[0].code, "hostname");
    let expired = audit(
        cert("expired.crt"),
        vec![],
        vec![root.clone()],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(expired.findings[0].code, "validity");
    let untrusted = audit(
        cert("leaf.crt"),
        vec![],
        vec![cert("bad-issuer.crt")],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(untrusted.findings[0].code, "untrusted");
    let mut corrupted = cert("leaf.crt").as_ref().to_vec();
    let last = corrupted.len() - 1;
    corrupted[last] ^= 1;
    let broken = audit(
        CertificateDer::from(corrupted),
        vec![],
        vec![cert("root.crt")],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(broken.findings[0].code, "signature");
    let constrained = audit(
        cert("bad-constraints.crt"),
        vec![cert("bad-issuer.crt")],
        vec![root],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(constrained.findings[0].code, "constraints");
}
#[test]
fn parser_reports_duplicate_unrelated_and_malformed_blocks() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/leaf.crt");
    let pem = fs::read(path).unwrap();
    let mut bundle = pem.clone();
    bundle.extend_from_slice(
        b"\n-----BEGIN UNRELATED DATA-----\nYWJj\n-----END UNRELATED DATA-----\n",
    );
    bundle.extend_from_slice(&pem);
    let (certs, findings) = parse_bundle(&bundle, &Limits::default()).unwrap();
    assert_eq!(certs.len(), 1);
    assert!(findings.iter().any(|f| f.code == "duplicate_certificate"));
    assert!(findings.iter().any(|f| f.code == "unrelated_pem"));
    assert!(parse_bundle(
        b"-----BEGIN CERTIFICATE-----\n%%%\n-----END CERTIFICATE-----",
        &Limits::default()
    )
    .is_err());
}
#[test]
fn parses_bounded_der_certificate() {
    let pem = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/leaf.crt")).unwrap();
    let (certs, _) = parse_bundle(&pem, &Limits::default()).unwrap();
    let (der_certs, findings) = parse_bundle(certs[0].as_ref(), &Limits::default()).unwrap();
    assert!(findings.is_empty());
    assert_eq!(der_certs[0].as_ref(), certs[0].as_ref());
    let tight = Limits {
        max_encoded_bytes: certs[0].as_ref().len() - 1,
        ..Limits::default()
    };
    assert_eq!(
        parse_bundle(certs[0].as_ref(), &tight).unwrap_err().code(),
        "byte_limit"
    );
}
#[test]
fn cli_is_offline_and_emits_stable_fingerprints() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_tls-chain-policy-auditor"))
        .args(["--leaf"])
        .arg(root.join("fixtures/leaf.crt"))
        .args(["--anchor"])
        .arg(root.join("fixtures/root.crt"))
        .args([
            "--hostname",
            "service.example",
            "--at",
            "2030-01-01T00:00:00Z",
        ])
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["valid"], true);
    assert!(report["certificates"][0].as_str().unwrap().len() == 64);
    let repeat = Command::new(env!("CARGO_BIN_EXE_tls-chain-policy-auditor"))
        .args(["--leaf"])
        .arg(root.join("fixtures/leaf.crt"))
        .args(["--anchor"])
        .arg(root.join("fixtures/root.crt"))
        .args([
            "--hostname",
            "service.example",
            "--at",
            "2030-01-01T00:00:00Z",
        ])
        .output()
        .unwrap();
    assert_eq!(output.stdout, repeat.stdout);
}
