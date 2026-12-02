use rustls_pki_types::CertificateDer;
use std::{fs, path::Path};
use tls_chain_verifier::{load_bundle, verify, Limits};

fn cert(name: &str) -> CertificateDer<'static> {
    let bytes = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name),
    )
    .unwrap();
    let content = String::from_utf8(bytes).unwrap();
    let body: String = content
        .split("-----BEGIN CERTIFICATE-----")
        .nth(1)
        .unwrap()
        .split("-----END CERTIFICATE-----")
        .next()
        .unwrap()
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let der = base64(&body);
    CertificateDer::from(der)
}
fn base64(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for b in s.bytes().take_while(|b| *b != b'=') {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("bad base64"),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}
#[test]
fn verifies_explicit_trust_and_reports_hostname_and_constraint_failures() {
    let limits = Limits::default();
    let root = cert("root.crt");
    let good = verify(
        cert("leaf.crt"),
        vec![],
        vec![root.clone()],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert!(good.valid, "{good:?}");
    let wrong_host = verify(
        cert("leaf.crt"),
        vec![],
        vec![root],
        "wrong.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(wrong_host.diagnostics[0].code, "hostname");
    let constrained = verify(
        cert("bad-constraints.crt"),
        vec![cert("bad-issuer.crt")],
        vec![cert("root.crt")],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(constrained.diagnostics[0].code, "constraints");
    let expired = verify(
        cert("expired.crt"),
        vec![],
        vec![cert("root.crt")],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(expired.diagnostics[0].code, "validity");
    let untrusted = verify(
        cert("leaf.crt"),
        vec![],
        vec![cert("bad-issuer.crt")],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(untrusted.diagnostics[0].code, "untrusted");
    let cycle = verify(
        cert("leaf.crt"),
        vec![cert("root.crt")],
        vec![cert("bad-issuer.crt")],
        "service.example",
        "2030-01-01T00:00:00Z",
        &limits,
    )
    .unwrap();
    assert_eq!(cycle.diagnostics[0].code, "cycle");
}
#[test]
fn bundle_loader_enforces_encoded_size() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/leaf.crt");
    let limits = Limits {
        max_encoded_bytes: 10,
        ..Limits::default()
    };
    assert!(load_bundle(&path, &limits).is_err());
}

#[test]
fn cli_reports_valid_and_hostname_failure_from_fixtures() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = |hostname: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_tls-chain-verifier"))
            .args(["--leaf"])
            .arg(root.join("fixtures/leaf.crt"))
            .args(["--anchor"])
            .arg(root.join("fixtures/root.crt"))
            .args(["--hostname", hostname, "--at", "2030-01-01T00:00:00Z"])
            .output()
            .unwrap()
    };
    let valid = run("service.example");
    assert!(valid.status.success());
    let report: serde_json::Value = serde_json::from_slice(&valid.stdout).unwrap();
    assert_eq!(report["valid"], true);

    let invalid = run("wrong.example");
    assert_eq!(invalid.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&invalid.stdout).unwrap();
    assert_eq!(report["valid"], false);
    assert_eq!(report["diagnostics"][0]["code"], "hostname");
}
