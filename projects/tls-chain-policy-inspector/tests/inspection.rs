use rcgen::{BasicConstraints, Certificate, CertificateParams, IsCa, KeyPair, KeyUsagePurpose};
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
