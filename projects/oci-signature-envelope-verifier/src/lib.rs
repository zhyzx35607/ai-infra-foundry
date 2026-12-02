use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt, fs, path::Path};

pub const MAX_ENVELOPE_BYTES: usize = 1_048_576;
pub const MAX_PAYLOAD_BYTES: u64 = 1_073_741_824;
pub const MAX_POLICY_BYTES: usize = 262_144;
const SIGNING_PREFIX: &[u8] = b"oci-signature-envelope-v1\0";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub version: u32,
    pub subject: String,
    pub payload: PayloadReference,
    pub signature: SignatureRecord,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PayloadReference {
    pub digest: String,
    pub size: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SignatureRecord {
    pub key_id: String,
    pub algorithm: String,
    pub value: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub trusted_keys: BTreeMap<String, TrustedKey>,
    pub allowed_algorithms: Vec<String>,
    pub allowed_subjects: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedKey {
    pub algorithm: String,
    pub public_key: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pass,
    Fail,
    NotChecked,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub accepted: bool,
    pub parse: Outcome,
    pub integrity: Outcome,
    pub signature: Outcome,
    pub authorization: Outcome,
    pub details: Vec<String>,
}
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(&'static str),
    TooLarge,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json(e) => write!(f, "invalid JSON: {e}"),
            Self::Invalid(s) => write!(f, "invalid envelope: {s}"),
            Self::TooLarge => write!(f, "input exceeds configured size limit"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub fn parse_envelope(input: &[u8]) -> Result<Envelope, Error> {
    if input.len() > MAX_ENVELOPE_BYTES {
        return Err(Error::TooLarge);
    }
    let e: Envelope = serde_json::from_slice(input).map_err(Error::Json)?;
    if e.version != 1 {
        return Err(Error::Invalid("unsupported version"));
    }
    if !valid_text(&e.subject) || !valid_text(&e.signature.key_id) {
        return Err(Error::Invalid(
            "subject and key_id must be non-empty bounded text",
        ));
    }
    if e.payload.size > MAX_PAYLOAD_BYTES {
        return Err(Error::Invalid("payload size exceeds limit"));
    }
    let digest = e
        .payload
        .digest
        .strip_prefix("sha256:")
        .ok_or(Error::Invalid("digest must use sha256"))?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid(
            "digest must contain 64 lowercase hexadecimal characters",
        ));
    }
    if e.signature.algorithm != "Ed25519" {
        return Err(Error::Invalid("unsupported signature algorithm"));
    }
    let signature = STANDARD
        .decode(&e.signature.value)
        .map_err(|_| Error::Invalid("signature is not valid base64"))?;
    if signature.len() != 64 {
        return Err(Error::Invalid("Ed25519 signature must be 64 bytes"));
    }
    Ok(e)
}

fn valid_text(s: &str) -> bool {
    !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control)
}
pub fn signing_message(e: &Envelope) -> Vec<u8> {
    let mut out = SIGNING_PREFIX.to_vec();
    for value in [
        &e.signature.key_id,
        &e.signature.algorithm,
        &e.subject,
        &e.payload.digest,
    ] {
        out.extend_from_slice(&(value.len() as u32).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    out.extend_from_slice(&e.payload.size.to_be_bytes());
    out
}

pub fn verify(envelope: &Envelope, payload: &[u8], policy: &Policy) -> Report {
    let mut report = Report {
        accepted: false,
        parse: Outcome::Pass,
        integrity: Outcome::NotChecked,
        signature: Outcome::NotChecked,
        authorization: Outcome::NotChecked,
        details: Vec::new(),
    };
    let digest = format!("sha256:{}", hex::encode(Sha256::digest(payload)));
    if payload.len() as u64 != envelope.payload.size || digest != envelope.payload.digest {
        report.integrity = Outcome::Fail;
        report
            .details
            .push("payload size or SHA-256 digest does not match the envelope".into());
        report.signature = Outcome::NotChecked;
        report.authorization = Outcome::NotChecked;
        return report;
    }
    report.integrity = Outcome::Pass;
    let decoded = match STANDARD.decode(&envelope.signature.value) {
        Ok(v) => v,
        Err(_) => {
            report.signature = Outcome::Fail;
            report.details.push("signature encoding is invalid".into());
            return report;
        }
    };
    let signature_bytes: [u8; 64] = match decoded.try_into() {
        Ok(v) => v,
        Err(_) => {
            report.signature = Outcome::Fail;
            report.details.push("signature has incorrect length".into());
            return report;
        }
    };
    let signature = Signature::from_bytes(&signature_bytes);
    let key_record = match policy.trusted_keys.get(&envelope.signature.key_id) {
        Some(key) => key,
        None => {
            report.signature = Outcome::NotChecked;
            report.authorization = Outcome::Fail;
            report
                .details
                .push("signature key_id has no supplied public key".into());
            return report;
        }
    };
    if key_record.algorithm != envelope.signature.algorithm {
        report.signature = Outcome::Fail;
        report
            .details
            .push("public key algorithm does not match envelope algorithm".into());
        return report;
    }
    let key_bytes: [u8; 32] = match STANDARD
        .decode(&key_record.public_key)
        .ok()
        .and_then(|v| v.try_into().ok())
    {
        Some(v) => v,
        None => {
            report.signature = Outcome::Fail;
            report.details.push("public key encoding is invalid".into());
            return report;
        }
    };
    let key = match VerifyingKey::from_bytes(&key_bytes) {
        Ok(k) => k,
        Err(_) => {
            report.signature = Outcome::Fail;
            report.details.push("public key is invalid".into());
            return report;
        }
    };
    match key.verify(&signing_message(envelope), &signature) {
        Ok(()) => report.signature = Outcome::Pass,
        Err(_) => {
            report.signature = Outcome::Fail;
            report
                .details
                .push("Ed25519 signature verification failed".into());
            return report;
        }
    }
    let authorized = policy
        .allowed_algorithms
        .iter()
        .any(|a| a == &envelope.signature.algorithm)
        && policy
            .allowed_subjects
            .iter()
            .any(|s| s == &envelope.subject);
    report.authorization = if authorized {
        Outcome::Pass
    } else {
        Outcome::Fail
    };
    if !authorized {
        report.details.push(
            "signature is valid but key algorithm or artifact subject is disallowed by policy"
                .into(),
        );
    }
    report.accepted = authorized;
    report
}

pub fn load_json<T: for<'de> Deserialize<'de>>(path: &Path, max: usize) -> Result<T, Error> {
    let bytes = fs::read(path)?;
    if bytes.len() > max {
        return Err(Error::TooLarge);
    }
    serde_json::from_slice(&bytes).map_err(Error::Json)
}
