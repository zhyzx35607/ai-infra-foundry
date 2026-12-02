//! Offline bounded TLS certificate bundle and path policy auditing.
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path};
use thiserror::Error;
use webpki::{anchor_from_trusted_cert, EndEntityCert, KeyUsage};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_certificates: usize,
    pub max_depth: usize,
    pub max_encoded_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_certificates: 128,
            max_depth: 12,
            max_encoded_bytes: 4 * 1024 * 1024,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub valid: bool,
    pub hostname: String,
    pub certificates: Vec<String>,
    pub chain: Vec<String>,
    pub findings: Vec<Finding>,
    pub evidence: Vec<DecisionEvidence>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionEvidence {
    pub check: String,
    pub outcome: String,
    pub certificates: Vec<String>,
}
#[derive(Debug, Error)]
pub enum AuditError {
    #[error("bundle exceeds encoded byte limit")]
    ByteLimit,
    #[error("bundle exceeds certificate count limit")]
    CertificateLimit,
    #[error("invalid PEM bundle at byte {offset}: {reason}")]
    Pem { offset: usize, reason: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid validation time: {0}")]
    Time(String),
    #[error("invalid input: {0}")]
    Input(String),
}
impl AuditError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ByteLimit => "byte_limit",
            Self::CertificateLimit => "certificate_limit",
            Self::Pem { .. } => "malformed_pem",
            Self::Io(_) => "io_error",
            Self::Time(_) => "invalid_time",
            Self::Input(_) => "invalid_input",
        }
    }
}
fn finding(code: &str, msg: impl Into<String>, fp: Option<String>) -> Finding {
    Finding {
        code: code.into(),
        message: msg.into(),
        fingerprint: fp,
    }
}
fn fingerprint(cert: &[u8]) -> String {
    let digest = Sha256::digest(cert);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parse a bounded PEM bundle. Only CERTIFICATE blocks are accepted; unrelated PEM blocks
/// and non-whitespace text are surfaced as typed diagnostics rather than silently ignored.
pub fn parse_bundle(
    data: &[u8],
    limits: &Limits,
) -> Result<(Vec<CertificateDer<'static>>, Vec<Finding>), AuditError> {
    if data.len() > limits.max_encoded_bytes {
        return Err(AuditError::ByteLimit);
    }
    // Accept a single binary DER certificate as well as PEM. DER is self-delimiting;
    // concatenated DER objects are intentionally rejected to avoid ambiguous framing.
    let text = match std::str::from_utf8(data) {
        Ok(text) => text,
        Err(error) => {
            if EndEntityCert::try_from(&CertificateDer::from(data.to_vec())).is_ok() {
                return Ok((vec![CertificateDer::from(data.to_vec())], Vec::new()));
            }
            return Err(AuditError::Pem {
                offset: error.valid_up_to(),
                reason: "input is neither a PEM bundle nor a DER certificate".into(),
            });
        }
    };
    if !text.trim_start().starts_with("-----BEGIN ") {
        if EndEntityCert::try_from(&CertificateDer::from(data.to_vec())).is_ok() {
            return Ok((vec![CertificateDer::from(data.to_vec())], Vec::new()));
        }
        return Err(AuditError::Pem {
            offset: 0,
            reason: "input is neither a PEM bundle nor a DER certificate".into(),
        });
    }
    let mut certs = Vec::new();
    let mut findings = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = 0usize;
    while cursor < text.len() {
        let rest = &text[cursor..];
        let next_cert = rest.find("-----BEGIN CERTIFICATE-----");
        let next_begin = rest.find("-----BEGIN ");
        let next = match (next_cert, next_begin) {
            (Some(c), Some(b)) => c.min(b),
            (Some(c), None) => c,
            (None, Some(b)) => b,
            (None, None) => {
                if !rest.trim().is_empty() {
                    findings.push(finding(
                        "unrelated_data",
                        "non-whitespace data outside PEM blocks",
                        None,
                    ));
                }
                break;
            }
        };
        if !rest[..next].trim().is_empty() {
            findings.push(finding(
                "unrelated_data",
                "non-whitespace data outside PEM blocks",
                None,
            ));
        }
        cursor += next;
        if text[cursor..].starts_with("-----BEGIN CERTIFICATE-----") {
            const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
            const END: &str = "-----END CERTIFICATE-----";
            let body_start = cursor + BEGIN.len();
            let end = text[body_start..]
                .find(END)
                .ok_or_else(|| AuditError::Pem {
                    offset: cursor,
                    reason: "unterminated certificate block".into(),
                })?
                + body_start;
            let body = text[body_start..end]
                .chars()
                .filter(|c| !c.is_ascii_whitespace())
                .collect::<String>();
            let der = decode_base64(&body).map_err(|reason| AuditError::Pem {
                offset: cursor,
                reason,
            })?;
            if EndEntityCert::try_from(&CertificateDer::from(der.clone())).is_err() {
                return Err(AuditError::Pem {
                    offset: cursor,
                    reason: "malformed DER certificate".into(),
                });
            }
            let fp = fingerprint(&der);
            if !seen.insert(fp.clone()) {
                findings.push(finding(
                    "duplicate_certificate",
                    "certificate appears more than once",
                    Some(fp),
                ));
            } else {
                if certs.len() >= limits.max_certificates {
                    return Err(AuditError::CertificateLimit);
                }
                certs.push(CertificateDer::from(der));
            }
            cursor = end + END.len();
        } else {
            let label_start = cursor + "-----BEGIN ".len();
            let label_end = text[label_start..]
                .find("-----")
                .ok_or_else(|| AuditError::Pem {
                    offset: cursor,
                    reason: "malformed PEM label".into(),
                })?
                + label_start;
            let label = &text[label_start..label_end];
            let end_marker = format!("-----END {label}-----");
            let after_label = label_end + 5;
            let end = text[after_label..]
                .find(&end_marker)
                .ok_or_else(|| AuditError::Pem {
                    offset: cursor,
                    reason: "unterminated PEM block".into(),
                })?
                + after_label;
            findings.push(finding(
                "unrelated_pem",
                format!("ignored PEM block labeled {label}"),
                None,
            ));
            cursor = end + end_marker.len();
        }
    }
    if certs.is_empty() {
        return Err(AuditError::Input(
            "bundle contains no certificate blocks".into(),
        ));
    }
    Ok((certs, findings))
}
fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(input)
        .map_err(|_| "invalid base64 certificate data".into())
}

pub fn load_bundle(
    path: &Path,
    limits: &Limits,
) -> Result<(Vec<CertificateDer<'static>>, Vec<Finding>), AuditError> {
    let size = fs::metadata(path)?.len();
    if size > limits.max_encoded_bytes as u64 {
        return Err(AuditError::ByteLimit);
    }
    let data = fs::read(path)?;
    parse_bundle(&data, limits)
}

/// Verify an end entity using only provided intermediates and explicit trust anchors.
pub fn audit(
    leaf: CertificateDer<'static>,
    intermediates: Vec<CertificateDer<'static>>,
    anchors: Vec<CertificateDer<'static>>,
    hostname: &str,
    at: &str,
    limits: &Limits,
) -> Result<Report, AuditError> {
    if intermediates
        .len()
        .saturating_add(anchors.len())
        .saturating_add(1)
        > limits.max_certificates
    {
        return Err(AuditError::CertificateLimit);
    }
    if intermediates.len() > limits.max_depth {
        return Err(AuditError::Input(
            "intermediate count exceeds maximum path depth".into(),
        ));
    }
    if anchors.is_empty() {
        return Err(AuditError::Input(
            "at least one explicit trust anchor is required".into(),
        ));
    }
    let dt = time::OffsetDateTime::parse(at, &time::format_description::well_known::Rfc3339)
        .map_err(|e| AuditError::Time(e.to_string()))?;
    let epoch = u64::try_from(dt.unix_timestamp())
        .map_err(|_| AuditError::Time("timestamp precedes Unix epoch".into()))?;
    let now = UnixTime::since_unix_epoch(std::time::Duration::from_secs(epoch));
    let end = EndEntityCert::try_from(&leaf)
        .map_err(|e| AuditError::Input(format!("invalid leaf certificate: {e}")))?;
    let trust = anchors
        .iter()
        .map(anchor_from_trusted_cert)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| AuditError::Input(format!("invalid trust anchor: {e}")))?;
    let server = ServerName::try_from(hostname.to_owned())
        .map_err(|e| AuditError::Input(format!("invalid hostname: {e}")))?;
    let algorithms = &[
        webpki::ring::ECDSA_P256_SHA256,
        webpki::ring::ECDSA_P256_SHA384,
        webpki::ring::ECDSA_P384_SHA256,
        webpki::ring::ECDSA_P384_SHA384,
        webpki::ring::ED25519,
        webpki::ring::RSA_PKCS1_2048_8192_SHA256,
        webpki::ring::RSA_PKCS1_2048_8192_SHA384,
        webpki::ring::RSA_PKCS1_2048_8192_SHA512,
        webpki::ring::RSA_PSS_2048_8192_SHA256_LEGACY_KEY,
    ];
    let mut findings = Vec::new();
    let mut evidence = Vec::new();
    let mut path = vec![fingerprint(leaf.as_ref())];
    let mut path_verified = false;
    match end.verify_for_usage(
        algorithms,
        &trust,
        &intermediates,
        now,
        KeyUsage::server_auth(),
        None,
        None,
    ) {
        Ok(verified) => {
            path_verified = true;
            path.extend(
                verified
                    .intermediate_certificates()
                    .map(|c| fingerprint(c.der().as_ref())),
            );
            if let Some((anchor, _)) = anchors
                .iter()
                .zip(&trust)
                .find(|(_, candidate)| std::ptr::eq(*candidate, verified.anchor()))
            {
                path.push(fingerprint(anchor.as_ref()));
            }
            evidence.push(DecisionEvidence {
                check: "path_and_server_policy".into(),
                outcome: "passed".into(),
                certificates: path.clone(),
            });
        }
        Err(e) => {
            let detail = format!("{e:?}");
            let lower = detail.to_ascii_lowercase();
            let code = if lower.contains("expired") || lower.contains("notvalid") {
                "validity"
            } else if lower.contains("signature") {
                "signature"
            } else if lower.contains("ca")
                || lower.contains("keyusage")
                || lower.contains("constraint")
            {
                "constraints"
            } else if lower.contains("trust") || lower.contains("issuer") || lower.contains("chain")
            {
                "untrusted"
            } else {
                "invalid_certificate"
            };
            findings.push(finding(code, detail, Some(fingerprint(leaf.as_ref()))));
            evidence.push(DecisionEvidence {
                check: "path_and_server_policy".into(),
                outcome: "failed".into(),
                certificates: vec![fingerprint(leaf.as_ref())],
            });
        }
    }
    if path_verified {
        for cert in &intermediates {
            let fp = fingerprint(cert.as_ref());
            if !path.contains(&fp) {
                findings.push(finding(
                    "unrelated_certificate",
                    "supplied intermediate is not part of the verified chain",
                    Some(fp),
                ));
            }
        }
    }
    if let Err(e) = end.verify_is_valid_for_subject_name(&server) {
        findings.push(finding(
            "hostname",
            format!("{e:?}"),
            Some(fingerprint(leaf.as_ref())),
        ));
        evidence.push(DecisionEvidence {
            check: "hostname".into(),
            outcome: "failed".into(),
            certificates: vec![fingerprint(leaf.as_ref())],
        });
    } else {
        evidence.push(DecisionEvidence {
            check: "hostname".into(),
            outcome: "passed".into(),
            certificates: vec![fingerprint(leaf.as_ref())],
        });
    }
    let mut cert_fingerprints = vec![fingerprint(leaf.as_ref())];
    cert_fingerprints.extend(intermediates.iter().map(|c| fingerprint(c.as_ref())));
    cert_fingerprints.extend(anchors.iter().map(|c| fingerprint(c.as_ref())));
    Ok(Report {
        schema_version: 1,
        valid: findings.is_empty(),
        hostname: hostname.into(),
        certificates: cert_fingerprints,
        chain: path,
        findings,
        evidence,
    })
}
