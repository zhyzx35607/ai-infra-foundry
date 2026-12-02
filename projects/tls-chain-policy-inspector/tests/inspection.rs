use rcgen::{BasicConstraints, Certificate, CertificateParams, IsCa, KeyPair, KeyUsagePurpose};
use std::process::Command;
use time::{macros::datetime, OffsetDateTime};
use tls_chain_policy_inspector::{inspect, parse_certificates, Policy};

fn ca(name: &str) -> (Certificate, KeyPair) {
    let key = KeyPair::generate().unwrap();
    let mut p = CertificateParams::new(vec![]).unwrap();
    p.distinguished_name = rcgen::DistinguishedName::new();
    p.distinguished_name.push(rcgen::DnType::CommonName, name);
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    (p.self_signed(&key).unwrap(), key)
}

fn leaf(
    ca: &Certificate,
    ca_key: &KeyPair,
    hostname: &str,
    before: OffsetDateTime,
    after: OffsetDateTime,
) -> Certificate {
    let key = KeyPair::generate().unwrap();
    let mut p = CertificateParams::new(vec![hostname.into()]).unwrap();
    p.not_before = before;
    p.not_after = after;
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    p.signed_by(&key, ca, ca_key).unwrap()
}

fn intermediate(name: &str, issuer: &Certificate, issuer_key: &KeyPair) -> (Certificate, KeyPair) {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec![]).unwrap();
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    (params.signed_by(&key, issuer, issuer_key).unwrap(), key)
}

fn policy(host: &str, time: u64) -> Policy {
    Policy {
        now_unix: time,
        hostname: host.into(),
        min_rsa_bits: 2048,
        allow_sha1: false,
    }
}

#[test]
fn generated_chains_report_success_expiry_hostname_and_explicit_root_failures() {
    let now = datetime!(2025-01-01 0:00 UTC).unix_timestamp() as u64;
    let (root, root_key) = ca("Test Root");
    let valid = leaf(
        &root,
        &root_key,
        "service.example",
        datetime!(2024-01-01 0:00 UTC),
        datetime!(2026-01-01 0:00 UTC),
    );
    let expired = leaf(
        &root,
        &root_key,
        "service.example",
        datetime!(2021-01-01 0:00 UTC),
        datetime!(2022-01-01 0:00 UTC),
    );
    let chain = vec![valid.der().to_vec()];
    let roots = vec![root.der().to_vec()];
    let report = inspect(&chain, &roots, &policy("service.example", now)).unwrap();
    assert!(report.trusted && report.hostname_valid && report.findings.is_empty());
    let report = inspect(
        &[expired.der().to_vec()],
        &roots,
        &policy("service.example", now),
    )
    .unwrap();
    assert!(report
        .findings
        .iter()
        .any(|f| f.code == "certificate_time_invalid"));
    let report = inspect(&chain, &roots, &policy("other.example", now)).unwrap();
    assert!(
        !report.hostname_valid
            && report
                .findings
                .iter()
                .any(|f| f.code == "hostname_mismatch")
    );
    let (other_root, _) = ca("Other Root");
    let report = inspect(
        &chain,
        &[other_root.der().to_vec()],
        &policy("service.example", now),
    )
    .unwrap();
    assert!(!report.trusted && report.findings.iter().any(|f| f.code == "untrusted_root"));
}

#[test]
fn parser_accepts_pem_bundle_and_rejects_trailing_der() {
    let (root, _) = ca("Parser Root");
    let pem = root.pem();
    assert_eq!(parse_certificates(pem.as_bytes()).unwrap().len(), 1);
    let mut der = root.der().to_vec();
    der.push(0);
    assert!(parse_certificates(&der).is_err());
}

#[test]
fn builds_and_verifies_intermediate_path_and_reports_missing_intermediate() {
    let now = datetime!(2025-01-01 0:00 UTC).unix_timestamp() as u64;
    let (root, root_key) = ca("Path Root");
    let (issuer, issuer_key) = intermediate("Path Issuer", &root, &root_key);
    let end_entity = leaf(
        &issuer,
        &issuer_key,
        "path.example",
        datetime!(2024-01-01 0:00 UTC),
        datetime!(2026-01-01 0:00 UTC),
    );
    let roots = vec![root.der().to_vec()];
    let full = inspect(
        &[end_entity.der().to_vec(), issuer.der().to_vec()],
        &roots,
        &policy("path.example", now),
    )
    .unwrap();
    assert!(full.trusted);
    assert_eq!(full.verification_path, vec![0, 1]);
    assert_eq!(full.certificates[0].signature_valid, Some(true));
    assert_eq!(full.certificates[1].signature_valid, Some(true));

    let absent = inspect(
        &[end_entity.der().to_vec()],
        &roots,
        &policy("path.example", now),
    )
    .unwrap();
    assert!(!absent.trusted);
    assert!(absent
        .findings
        .iter()
        .any(|f| f.code == "missing_intermediate"));
}

#[test]
fn reports_bad_signature_and_rsa_minimum_policy() {
    let now = datetime!(2025-01-01 0:00 UTC).unix_timestamp() as u64;
    let (root, root_key) = ca("Shared Issuer");
    let valid = leaf(
        &root,
        &root_key,
        "policy.example",
        datetime!(2024-01-01 0:00 UTC),
        datetime!(2026-01-01 0:00 UTC),
    );
    let (wrong_issuer, _) = ca("Shared Issuer");
    let bad = inspect(
        &[valid.der().to_vec()],
        &[wrong_issuer.der().to_vec()],
        &policy("policy.example", now),
    )
    .unwrap();
    assert!(bad.findings.iter().any(|f| f.code == "signature_invalid"));

    let mut strict = policy("policy.example", now);
    strict.min_rsa_bits = 4096;
    let fixture_leaf = parse_certificates(include_bytes!("../fixtures/leaf.crt")).unwrap();
    let fixture_root = parse_certificates(include_bytes!("../fixtures/root.crt")).unwrap();
    let weak_key = inspect(&fixture_leaf, &fixture_root, &strict).unwrap();
    assert!(weak_key.findings.iter().any(|f| f.code == "weak_rsa_key"));
}

#[test]
fn cli_emits_repeatable_json_diagnostics() {
    let binary = env!("CARGO_BIN_EXE_tls-chain-policy-inspector");
    let args = [
        "--chain",
        "fixtures/leaf.crt",
        "--roots",
        "fixtures/root.crt",
        "--hostname",
        "service.example",
        "--time",
        "1735689600",
    ];
    let first = Command::new(binary).args(args).output().unwrap();
    let second = Command::new(binary).args(args).output().unwrap();
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(first.stdout, second.stdout);
    let json: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(json["verification_path"], serde_json::json!([0]));
    assert_eq!(json["trusted"], true);
    assert!(json["findings"].as_array().unwrap().is_empty());
}
