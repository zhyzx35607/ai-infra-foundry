//! Offline, bounded certificate path construction and TLS server validation.
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};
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
pub struct Diagnostic {
    pub code: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub valid: bool,
    pub hostname: String,
    pub path: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Error)]
pub enum VerifyError {
    #[error("bundle exceeds encoded byte limit")]
    ByteLimit,
    #[error("bundle exceeds certificate count limit")]
    CertificateLimit,
    #[error("invalid certificate bundle: {0}")]
    Bundle(String),
    #[error("invalid time: {0}")]
    Time(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Parse PEM bundles (or one DER certificate), enforcing limits before allocation grows unbounded.
pub fn load_bundle(
    path: &Path,
    limits: &Limits,
) -> Result<Vec<CertificateDer<'static>>, VerifyError> {
    let bytes = fs::read(path)?;
    if bytes.len() > limits.max_encoded_bytes {
        return Err(VerifyError::ByteLimit);
    }
    let certs = if bytes.starts_with(b"-----BEGIN CERTIFICATE-----")
        || bytes
            .windows(27)
            .any(|w| w == b"-----BEGIN CERTIFICATE-----")
    {
        let text = std::str::from_utf8(&bytes).map_err(|e| VerifyError::Bundle(e.to_string()))?;
        let mut out = Vec::new();
        for section in text.split("-----BEGIN CERTIFICATE-----").skip(1) {
            let body = section
                .split("-----END CERTIFICATE-----")
                .next()
                .ok_or_else(|| VerifyError::Bundle("unterminated PEM certificate".into()))?;
            let compact: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            if compact.is_empty() {
                return Err(VerifyError::Bundle("empty PEM certificate".into()));
            }
            let der = decode_base64(&compact)?;
            out.push(CertificateDer::from(der));
            if out.len() > limits.max_certificates {
                return Err(VerifyError::CertificateLimit);
            }
        }
        out
    } else {
        vec![CertificateDer::from(bytes)]
    };
    if certs.len() > limits.max_certificates {
        return Err(VerifyError::CertificateLimit);
    }
    if certs.is_empty() {
        return Err(VerifyError::Bundle("no certificates found".into()));
    }
    Ok(certs)
}

fn decode_base64(s: &str) -> Result<Vec<u8>, VerifyError> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u8;
    for b in s.bytes() {
        if b == b'=' {
            break;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(VerifyError::Bundle("invalid base64 in PEM".into())),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    if bits == 6 {
        return Err(VerifyError::Bundle("invalid base64 length".into()));
    }
    Ok(out)
}

/// Validate a leaf against explicit anchors and intermediates at a fixed UTC timestamp.
pub fn verify(
    leaf: CertificateDer<'static>,
    intermediates: Vec<CertificateDer<'static>>,
    anchors: Vec<CertificateDer<'static>>,
    hostname: &str,
    at: &str,
    limits: &Limits,
) -> Result<Report, VerifyError> {
    if intermediates
        .len()
        .saturating_add(anchors.len())
        .saturating_add(1)
        > limits.max_certificates
    {
        return Err(VerifyError::CertificateLimit);
    }
    if intermediates.len() > limits.max_depth {
        return Err(VerifyError::Bundle(
            "intermediate count exceeds configured chain-depth limit".into(),
        ));
    }
    let datetime = time::OffsetDateTime::parse(at, &time::format_description::well_known::Rfc3339)
        .map_err(|e| VerifyError::Time(e.to_string()))?;
    let epoch = datetime
        .unix_timestamp()
        .try_into()
        .map_err(|_| VerifyError::Time("timestamp before epoch".into()))?;
    let now = UnixTime::since_unix_epoch(std::time::Duration::from_secs(epoch));
    let end = EndEntityCert::try_from(&leaf)
        .map_err(|e| VerifyError::Bundle(format!("leaf certificate: {e}")))?;
    let webpki_anchors = anchors
        .iter()
        .map(anchor_from_trusted_cert)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| VerifyError::Bundle(format!("trust anchor: {e}")))?;
    let hostname_result = ServerName::try_from(hostname.to_owned())
        .map_err(|e| VerifyError::Bundle(format!("hostname: {e}")))?;
    let algs = &[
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
    let result = end.verify_for_usage(
        algs,
        &webpki_anchors,
        &intermediates,
        now,
        KeyUsage::server_auth(),
        None,
        None,
    );
    let mut diagnostics = Vec::new();
    let mut path = vec!["leaf".to_owned()];
    match result {
        Ok(verified) => {
            for (index, _) in verified.intermediate_certificates().enumerate() {
                path.push(format!("intermediate:{index}"));
            }
            path.push("trust-anchor".into());
        }
        Err(error) => {
            let (code, message) = classify(error);
            diagnostics.push(Diagnostic { code, message });
            if diagnostics[0].code == "untrusted" && has_issuer_cycle(&intermediates) {
                diagnostics[0] = Diagnostic {
                    code: "cycle".into(),
                    message: "issuer graph contains a cycle and no trusted path".into(),
                };
            }
        }
    }
    if let Err(error) = end.verify_is_valid_for_subject_name(&hostname_result) {
        diagnostics.push(Diagnostic {
            code: "hostname".into(),
            message: error.to_string(),
        });
    }
    Ok(Report {
        schema_version: 1,
        valid: diagnostics.is_empty(),
        hostname: hostname.into(),
        path,
        diagnostics,
    })
}

fn classify(error: webpki::Error) -> (String, String) {
    let msg = format!("{error:?}");
    let lower = msg.to_ascii_lowercase();
    let code = if lower.contains("expired") || lower.contains("notvalid") {
        "validity"
    } else if lower.contains("signature") {
        "signature"
    } else if lower.contains("ca") || lower.contains("keyusage") || lower.contains("constraint") {
        "constraints"
    } else if lower.contains("trust") || lower.contains("issuer") || lower.contains("chain") {
        "untrusted"
    } else {
        "invalid_certificate"
    };
    (code.into(), msg)
}

fn has_issuer_cycle(certs: &[CertificateDer<'_>]) -> bool {
    let names: Vec<_> = certs
        .iter()
        .filter_map(|cert| names(cert.as_ref()))
        .collect();
    let mut graph = vec![Vec::new(); names.len()];
    for (child, (issuer, _)) in names.iter().enumerate() {
        for (candidate, (_, subject)) in names.iter().enumerate() {
            if issuer == subject {
                graph[child].push(candidate);
            }
        }
    }
    fn visit(node: usize, graph: &[Vec<usize>], state: &mut [u8]) -> bool {
        if state[node] == 1 {
            return true;
        }
        if state[node] == 2 {
            return false;
        }
        state[node] = 1;
        if graph[node].iter().any(|next| visit(*next, graph, state)) {
            return true;
        }
        state[node] = 2;
        false
    }
    let mut state = vec![0; graph.len()];
    (0..graph.len()).any(|node| visit(node, &graph, &mut state))
}

fn names(cert: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    fn item<'a>(input: &'a [u8], offset: &mut usize) -> Option<(u8, &'a [u8])> {
        let tag = *input.get(*offset)?;
        *offset += 1;
        let first = *input.get(*offset)?;
        *offset += 1;
        let len = if first & 0x80 == 0 {
            usize::from(first)
        } else {
            let count = usize::from(first & 0x7f);
            if count == 0 || count > std::mem::size_of::<usize>() {
                return None;
            }
            let mut size = 0usize;
            for byte in input.get(*offset..*offset + count)? {
                size = size.checked_mul(256)?.checked_add(usize::from(*byte))?;
            }
            *offset += count;
            size
        };
        let end = offset.checked_add(len)?;
        let value = input.get(*offset..end)?;
        *offset = end;
        Some((tag, value))
    }
    let mut outer = 0;
    let (0x30, cert_body) = item(cert, &mut outer)? else {
        return None;
    };
    let mut cert_offset = 0;
    let (0x30, tbs) = item(cert_body, &mut cert_offset)? else {
        return None;
    };
    let mut fields = 0;
    if tbs.first() == Some(&0xa0) {
        item(tbs, &mut fields)?;
    }
    item(tbs, &mut fields)?; // serial
    item(tbs, &mut fields)?; // signature algorithm
    let (_, issuer) = item(tbs, &mut fields)?;
    item(tbs, &mut fields)?; // validity
    let (_, subject) = item(tbs, &mut fields)?;
    Some((issuer.to_vec(), subject.to_vec()))
}
