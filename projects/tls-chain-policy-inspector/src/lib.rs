//! Offline, bounded certificate-chain inspection. Only roots supplied by the
//! caller are considered; this crate has no networking or system-store code.
use rustls_pki_types::{CertificateDer, ServerName};
use serde::Serialize;
use std::{collections::HashSet, fs, path::Path};
use thiserror::Error;
use x509_parser::prelude::FromDer;
use x509_parser::{parse_x509_certificate, pem::parse_x509_pem};

pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CERTIFICATES: usize = 64;

#[derive(Debug, Error)]
pub enum InspectError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("input exceeds {MAX_FILE_BYTES} byte limit")]
    TooLarge,
    #[error("input contains no certificates")]
    Empty,
    #[error("input contains more than {MAX_CERTIFICATES} certificates")]
    TooMany,
    #[error("invalid certificate input: {0}")]
    Parse(String),
    #[error("invalid hostname: {0}")]
    Hostname(String),
}

#[derive(Clone, Debug)]
pub struct Policy {
    pub now_unix: u64,
    pub hostname: String,
    pub min_rsa_bits: usize,
    pub allow_sha1: bool,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u8,
    pub policy: PolicyReport,
    pub trusted: bool,
    pub hostname_valid: bool,
    pub verification_path: Vec<usize>,
    pub findings: Vec<Finding>,
    pub certificates: Vec<CertificateDiagnostic>,
}

#[derive(Debug, Serialize)]
pub struct PolicyReport {
    pub trust_roots: usize,
    pub hostname: String,
    pub time_unix: u64,
    pub min_rsa_bits: usize,
    pub allow_sha1: bool,
    pub trust_source: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub certificate: Option<usize>,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct CertificateDiagnostic {
    pub index: usize,
    pub subject: String,
    pub issuer: String,
    pub is_trust_root: bool,
    pub self_issued: bool,
    pub signature_algorithm: String,
    pub public_key_algorithm: String,
    pub rsa_bits: Option<usize>,
    pub not_before_unix: Option<i64>,
    pub not_after_unix: Option<i64>,
    pub time_valid: bool,
    pub issuer_link: Option<usize>,
    pub signature_valid: Option<bool>,
}

/// Parse one bounded PEM bundle or one DER certificate. Multiple DER objects
/// are deliberately rejected: bundle boundaries must be explicit PEM blocks.
pub fn parse_certificates(bytes: &[u8]) -> Result<Vec<Vec<u8>>, InspectError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(InspectError::TooLarge);
    }
    let mut certs = Vec::new();
    if bytes.starts_with(b"-----BEGIN") {
        let mut rest = bytes;
        while !rest.is_empty() {
            let trimmed = trim_ascii_start(rest);
            if trimmed.is_empty() {
                break;
            }
            if !trimmed.starts_with(b"-----BEGIN CERTIFICATE-----") {
                return Err(InspectError::Parse(
                    "only CERTIFICATE PEM blocks are accepted".into(),
                ));
            }
            let (tail, pem) =
                parse_x509_pem(trimmed).map_err(|e| InspectError::Parse(e.to_string()))?;
            if pem.label != "CERTIFICATE" {
                return Err(InspectError::Parse(
                    "only CERTIFICATE PEM blocks are accepted".into(),
                ));
            }
            certs.push(pem.contents);
            rest = tail;
            if certs.len() > MAX_CERTIFICATES {
                return Err(InspectError::TooMany);
            }
        }
    } else {
        certs.push(bytes.to_vec());
    }
    if certs.is_empty() {
        return Err(InspectError::Empty);
    }
    for cert in &certs {
        let (tail, _) =
            parse_x509_certificate(cert).map_err(|e| InspectError::Parse(e.to_string()))?;
        if !tail.is_empty() {
            return Err(InspectError::Parse(
                "trailing bytes after DER certificate".into(),
            ));
        }
    }
    Ok(certs)
}

pub fn load_certificates(path: &Path) -> Result<Vec<Vec<u8>>, InspectError> {
    let metadata = fs::metadata(path).map_err(|source| InspectError::Io {
        path: path.display().to_string(),
        source,
    })?;
    if metadata.len() as usize > MAX_FILE_BYTES {
        return Err(InspectError::TooLarge);
    }
    let data = fs::read(path).map_err(|source| InspectError::Io {
        path: path.display().to_string(),
        source,
    })?;
    parse_certificates(&data)
}

pub fn inspect(
    chain_der: &[Vec<u8>],
    root_der: &[Vec<u8>],
    policy: &Policy,
) -> Result<Report, InspectError> {
    if chain_der.is_empty() || root_der.is_empty() {
        return Err(InspectError::Empty);
    }
    if chain_der.len() + root_der.len() > MAX_CERTIFICATES {
        return Err(InspectError::TooMany);
    }
    let server_name = ServerName::try_from(policy.hostname.clone())
        .map_err(|e| InspectError::Hostname(e.to_string()))?;
    let certs: Vec<CertificateDer<'_>> = chain_der
        .iter()
        .map(|x| CertificateDer::from(x.as_slice()))
        .collect();
    let roots: Vec<CertificateDer<'_>> = root_der
        .iter()
        .map(|x| CertificateDer::from(x.as_slice()))
        .collect();
    let mut findings = Vec::new();
    let mut diags = Vec::new();
    let mut path = Vec::new();
    let mut current = 0usize;
    let mut seen = HashSet::new();
    let mut leaf_time = true;
    let mut hostname_valid = false;

    // Resolve each issuer by exact DER subject/issuer name match; ambiguity is
    // surfaced instead of silently picking an arbitrary candidate.
    loop {
        if !seen.insert(current) {
            findings.push(f(
                "chain_cycle",
                Some(current),
                "issuer links contain a cycle",
            ));
            break;
        }
        path.push(current);
        let (_, cert) = parse_x509_certificate(&chain_der[current])
            .map_err(|e| InspectError::Parse(e.to_string()))?;
        let root_match = roots
            .iter()
            .position(|r| r.as_ref() == chain_der[current].as_slice());
        if current == 0 {
            hostname_valid = webpki::EndEntityCert::try_from(&certs[0])
                .and_then(|ee| ee.verify_is_valid_for_subject_name(&server_name))
                .is_ok();
            if !hostname_valid {
                findings.push(f(
                    "hostname_mismatch",
                    Some(0),
                    format!(
                        "leaf certificate does not match hostname {}",
                        policy.hostname
                    ),
                ));
            }
        }
        if let Some(_r) = root_match {
            break;
        }
        let issuer_matches: Vec<usize> = chain_der
            .iter()
            .enumerate()
            .filter_map(|(i, d)| {
                if i == current {
                    return None;
                }
                let (_, c) = parse_x509_certificate(d).ok()?;
                (cert.issuer() == c.subject()).then_some(i)
            })
            .collect();
        let issuer_root_matches: Vec<usize> = roots
            .iter()
            .enumerate()
            .filter_map(|(i, d)| {
                let (_, c) = parse_x509_certificate(d.as_ref()).ok()?;
                (cert.issuer() == c.subject()).then_some(i)
            })
            .collect();
        let next = if issuer_matches.len() == 1 {
            Some(issuer_matches[0])
        } else {
            None
        };
        let root_candidate = issuer_root_matches.len() == 1;
        if let Some(i) = next {
            current = i;
        } else if root_candidate {
            break;
        } else {
            if issuer_matches.len() > 1 || issuer_root_matches.len() > 1 {
                findings.push(f(
                    "ambiguous_issuer",
                    Some(current),
                    "multiple issuer certificates have the matching subject",
                ));
            } else {
                findings.push(f(
                    "missing_intermediate",
                    Some(current),
                    "issuer is absent from supplied chain and configured roots",
                ));
            }
            findings.push(f(
                "untrusted_root",
                Some(current),
                "chain does not terminate at a configured trust root",
            ));
            break;
        }
        if path.len() > MAX_CERTIFICATES {
            break;
        }
    }

    for (i, der) in chain_der.iter().enumerate() {
        let (_, cert) =
            parse_x509_certificate(der).map_err(|e| InspectError::Parse(e.to_string()))?;
        let subject = cert.subject().to_string();
        let issuer = cert.issuer().to_string();
        let alg = cert.signature_algorithm.algorithm.to_id_string();
        let key_alg = cert.public_key().algorithm.algorithm.to_id_string();
        let rsa_bits = if key_alg == "1.2.840.113549.1.1.1" {
            let (_, parsed_key) = x509_parser::public_key::RSAPublicKey::from_der(
                cert.public_key().subject_public_key.data.as_ref(),
            )
            .map_err(|e| InspectError::Parse(e.to_string()))?;
            Some(parsed_key.key_size())
        } else {
            None
        };
        let nb = cert.validity().not_before.timestamp();
        let na = cert.validity().not_after.timestamp();
        let valid = policy.now_unix as i64 >= nb && (policy.now_unix as i64) <= na;
        if !valid {
            findings.push(f(
                "certificate_time_invalid",
                Some(i),
                "certificate is outside its validity period",
            ));
            if i == 0 {
                leaf_time = false;
            }
        }
        if !policy.allow_sha1 && (alg == "1.2.840.113549.1.1.5" || alg == "1.2.840.10045.4.1") {
            findings.push(f(
                "weak_signature_algorithm",
                Some(i),
                format!("SHA-1 signature algorithm {alg} is disallowed"),
            ));
        }
        if let Some(bits) = rsa_bits {
            if bits < policy.min_rsa_bits {
                findings.push(f(
                    "weak_rsa_key",
                    Some(i),
                    format!(
                        "RSA key has {bits} bits; policy requires {}",
                        policy.min_rsa_bits
                    ),
                ));
            }
        }
        let link = chain_der.iter().enumerate().find_map(|(j, d)| {
            if i != j
                && parse_x509_certificate(d)
                    .ok()
                    .is_some_and(|(_, c)| cert.issuer() == c.subject())
            {
                Some(j)
            } else {
                None
            }
        });
        let linked_issuer = link.map(|j| chain_der[j].as_slice()).or_else(|| {
            roots.iter().find_map(|root| {
                parse_x509_certificate(root.as_ref())
                    .ok()
                    .is_some_and(|(_, issuer_cert)| cert.issuer() == issuer_cert.subject())
                    .then_some(root.as_ref())
            })
        });
        let verified_link = linked_issuer.map(|issuer| verify_cert_signature(der, issuer));
        if verified_link == Some(false) {
            findings.push(f(
                "signature_invalid",
                Some(i),
                "certificate signature does not verify with the linked issuer key",
            ));
        }
        diags.push(CertificateDiagnostic {
            index: i,
            subject,
            issuer,
            is_trust_root: root_der.iter().any(|r| r == der),
            self_issued: cert.subject() == cert.issuer(),
            signature_algorithm: alg,
            public_key_algorithm: key_alg,
            rsa_bits,
            not_before_unix: Some(nb),
            not_after_unix: Some(na),
            time_valid: valid,
            issuer_link: link,
            signature_valid: verified_link,
        });
    }
    let anchors: Vec<_> = roots
        .iter()
        .filter_map(|r| webpki::anchor_from_trusted_cert(r).ok())
        .collect();
    let intermediates: Vec<_> = certs.iter().skip(1).cloned().collect();
    let mut verified_path = Vec::new();
    let path_error = match webpki::EndEntityCert::try_from(&certs[0]) {
        Ok(leaf) => leaf
            .verify_for_usage(
                webpki::ALL_VERIFICATION_ALGS,
                &anchors,
                &intermediates,
                rustls_pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(
                    policy.now_unix,
                )),
                webpki::KeyUsage::server_auth(),
                None,
                None,
            )
            .map(|verified| {
                verified_path.push(0);
                for intermediate in verified.intermediate_certificates() {
                    if let Some((idx, _)) = chain_der.iter().enumerate().skip(1).find(|(_, der)| {
                        parse_x509_certificate(der).ok().is_some_and(|(_, parsed)| {
                            parsed.subject().as_raw() == intermediate.subject()
                        })
                    }) {
                        if !verified_path.contains(&idx) {
                            verified_path.push(idx);
                        }
                    }
                }
            })
            .err(),
        Err(e) => Some(e),
    };
    let trusted = path_error.is_none();
    if trusted && !verified_path.is_empty() {
        path = verified_path;
        for i in 0..chain_der.len() {
            if path.contains(&i) {
                continue;
            }
            if path.last().is_some_and(|current| {
                parse_x509_certificate(&chain_der[*current])
                    .ok()
                    .is_some_and(|(_, c)| {
                        parse_x509_certificate(&chain_der[i])
                            .ok()
                            .is_some_and(|(_, issuer)| c.issuer() == issuer.subject())
                    })
            }) {
                path.push(i);
            }
        }
    }
    if !trusted {
        let code = match path_error.as_ref() {
            Some(webpki::Error::CertExpired { .. })
            | Some(webpki::Error::CertNotValidYet { .. }) => "certificate_time_invalid",
            Some(webpki::Error::UnknownIssuer) => "untrusted_root",
            Some(_) => "chain_verification_failed",
            None => "chain_verification_failed",
        };
        if !findings.iter().any(|x| x.code == code) {
            findings.push(f(code, None, "webpki rejected the chain under the supplied time, usage, signatures, or trust roots"));
        }
    }
    findings.sort_by(|a, b| {
        (a.certificate.unwrap_or(usize::MAX), a.code)
            .cmp(&(b.certificate.unwrap_or(usize::MAX), b.code))
    });
    Ok(Report {
        schema_version: 1,
        policy: PolicyReport {
            trust_roots: root_der.len(),
            hostname: policy.hostname.clone(),
            time_unix: policy.now_unix,
            min_rsa_bits: policy.min_rsa_bits,
            allow_sha1: policy.allow_sha1,
            trust_source: "explicit_inputs_only",
        },
        trusted: trusted && leaf_time,
        hostname_valid,
        verification_path: path,
        findings,
        certificates: diags,
    })
}

fn verify_cert_signature(cert: &[u8], issuer: &[u8]) -> bool {
    let issuer_der = CertificateDer::from(issuer);
    let Ok(issuer_cert) = webpki::EndEntityCert::try_from(&issuer_der) else {
        return false;
    };
    let Ok((_, parsed)) = parse_x509_certificate(cert) else {
        return false;
    };
    let algs: &[&dyn rustls_pki_types::SignatureVerificationAlgorithm] =
        webpki::ALL_VERIFICATION_ALGS;
    algs.iter().any(|a| {
        issuer_cert
            .verify_signature(
                *a,
                parsed.tbs_certificate.as_ref(),
                parsed.signature_value.data.as_ref(),
            )
            .is_ok()
    })
}
fn f(code: &'static str, certificate: Option<usize>, message: impl Into<String>) -> Finding {
    Finding {
        code,
        certificate,
        message: message.into(),
    }
}
fn trim_ascii_start(mut b: &[u8]) -> &[u8] {
    while b.first().is_some_and(u8::is_ascii_whitespace) {
        b = &b[1..];
    }
    b
}
