//! Versioned, signed inference provenance records with content-free execution metadata.
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub kind: String,
    pub name: String,
    /// Lowercase hexadecimal SHA-256 digest of the artifact bytes.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runtime {
    pub name: String,
    pub version: String,
    /// Configuration values must not contain secrets or inference contents.
    #[serde(default)]
    pub config: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionMetadata {
    pub execution_id: String,
    pub started_at: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Optional keyed digest of a caller-held request identifier; never prompt text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub artifacts: Vec<Artifact>,
    pub runtime: Runtime,
    #[serde(default)]
    pub parents: Vec<String>,
    pub execution: ExecutionMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedManifest {
    pub manifest: Manifest,
    pub key_id: String,
    /// Ed25519 signature over canonical manifest bytes, lowercase hexadecimal.
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingCode {
    MissingArtifact,
    ChangedArtifact,
    UntrustedArtifact,
    UntrustedSigner,
    InvalidManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub code: FindingCode,
    pub subject: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyReport {
    pub allowed: bool,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Error)]
pub enum ProvenanceError {
    #[error("unsupported manifest version {0}")]
    UnsupportedVersion(u32),
    #[error("invalid artifact digest for {0}")]
    InvalidDigest(String),
    #[error("invalid key or signature encoding: {0}")]
    Encoding(String),
    #[error("signature verification failed")]
    InvalidSignature,
    #[error("serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Canonical encoding: fixed struct field order, artifacts and parent IDs sorted,
/// runtime configuration is a BTreeMap, and JSON has no insignificant whitespace.
pub fn canonical_bytes(manifest: &Manifest) -> Result<Vec<u8>, ProvenanceError> {
    validate(manifest)?;
    let mut normalized = manifest.clone();
    normalized
        .artifacts
        .sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
    normalized.parents.sort();
    Ok(serde_json::to_vec(&normalized)?)
}

pub fn validate(manifest: &Manifest) -> Result<(), ProvenanceError> {
    if manifest.version != MANIFEST_VERSION {
        return Err(ProvenanceError::UnsupportedVersion(manifest.version));
    }
    let mut seen = BTreeSet::new();
    for artifact in &manifest.artifacts {
        if artifact.sha256.len() != 64 || !artifact.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ProvenanceError::InvalidDigest(format!(
                "{}:{}",
                artifact.kind, artifact.name
            )));
        }
        if !seen.insert((&artifact.kind, &artifact.name)) {
            return Err(ProvenanceError::InvalidDigest(format!(
                "duplicate {}:{}",
                artifact.kind, artifact.name
            )));
        }
    }
    Ok(())
}

pub fn digest_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn sign(
    manifest: Manifest,
    key_id: impl Into<String>,
    key: &SigningKey,
) -> Result<SignedManifest, ProvenanceError> {
    let signature = key.sign(&canonical_bytes(&manifest)?);
    Ok(SignedManifest {
        manifest,
        key_id: key_id.into(),
        signature: hex::encode(signature.to_bytes()),
    })
}

pub fn verify(
    signed: &SignedManifest,
    trusted_keys: &BTreeMap<String, VerifyingKey>,
) -> Result<(), ProvenanceError> {
    let key = trusted_keys
        .get(&signed.key_id)
        .ok_or_else(|| ProvenanceError::Encoding(format!("untrusted key id {}", signed.key_id)))?;
    let raw =
        hex::decode(&signed.signature).map_err(|e| ProvenanceError::Encoding(e.to_string()))?;
    let signature =
        Signature::from_slice(&raw).map_err(|e| ProvenanceError::Encoding(e.to_string()))?;
    key.verify(&canonical_bytes(&signed.manifest)?, &signature)
        .map_err(|_| ProvenanceError::InvalidSignature)
}

pub fn public_key_hex(key: &VerifyingKey) -> String {
    hex::encode(key.as_bytes())
}
pub fn parse_public_key(hex_key: &str) -> Result<VerifyingKey, ProvenanceError> {
    let bytes = hex::decode(hex_key).map_err(|e| ProvenanceError::Encoding(e.to_string()))?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| ProvenanceError::Encoding("public key must be 32 bytes".into()))?;
    VerifyingKey::from_bytes(&array).map_err(|e| ProvenanceError::Encoding(e.to_string()))
}
pub fn parse_signing_key(hex_key: &str) -> Result<SigningKey, ProvenanceError> {
    let bytes = hex::decode(hex_key).map_err(|e| ProvenanceError::Encoding(e.to_string()))?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| ProvenanceError::Encoding("private key must be 32 bytes".into()))?;
    Ok(SigningKey::from_bytes(&array))
}
pub fn generate_signing_key() -> SigningKey {
    SigningKey::generate(&mut rand::rngs::OsRng)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedArtifact {
    pub kind: String,
    pub name: String,
    pub sha256: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Policy {
    #[serde(default)]
    pub required_artifacts: Vec<ExpectedArtifact>,
    /// If set, every actual artifact must be listed here with the same digest.
    #[serde(default)]
    pub trusted_artifacts: Vec<ExpectedArtifact>,
    #[serde(default)]
    pub trusted_key_ids: Vec<String>,
}

pub fn evaluate_policy(signed: &SignedManifest, policy: &Policy) -> PolicyReport {
    let mut findings = Vec::new();
    let actual: BTreeMap<_, _> = signed
        .manifest
        .artifacts
        .iter()
        .map(|a| ((a.kind.as_str(), a.name.as_str()), a.sha256.as_str()))
        .collect();
    let trusted: BTreeMap<_, _> = policy
        .trusted_artifacts
        .iter()
        .map(|a| ((a.kind.as_str(), a.name.as_str()), a.sha256.as_str()))
        .collect();
    for required in &policy.required_artifacts {
        match actual.get(&(required.kind.as_str(), required.name.as_str())) {
            None => findings.push(Finding {
                code: FindingCode::MissingArtifact,
                subject: format!("{}:{}", required.kind, required.name),
                message: "required artifact is absent".into(),
            }),
            Some(digest) if *digest != required.sha256 => findings.push(Finding {
                code: FindingCode::ChangedArtifact,
                subject: format!("{}:{}", required.kind, required.name),
                message: format!("digest changed from {} to {}", required.sha256, digest),
            }),
            _ => {}
        }
    }
    for artifact in &signed.manifest.artifacts {
        match trusted.get(&(artifact.kind.as_str(), artifact.name.as_str())) {
            Some(digest) if *digest == artifact.sha256 => {}
            _ => findings.push(Finding {
                code: FindingCode::UntrustedArtifact,
                subject: format!("{}:{}", artifact.kind, artifact.name),
                message: "artifact is not present in the trusted artifact set".into(),
            }),
        }
    }
    if !policy.trusted_key_ids.is_empty() && !policy.trusted_key_ids.contains(&signed.key_id) {
        findings.push(Finding {
            code: FindingCode::UntrustedSigner,
            subject: signed.key_id.clone(),
            message: "signing key ID is not trusted by policy".into(),
        });
    }
    PolicyReport {
        allowed: findings.is_empty(),
        findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manifest() -> Manifest {
        Manifest {
            version: 1,
            artifacts: vec![Artifact {
                kind: "model".into(),
                name: "demo".into(),
                sha256: "a".repeat(64),
            }],
            runtime: Runtime {
                name: "engine".into(),
                version: "1".into(),
                config: BTreeMap::new(),
            },
            parents: vec![],
            execution: ExecutionMetadata {
                execution_id: "run-1".into(),
                started_at: "2026-01-01T00:00:00Z".into(),
                input_tokens: 2,
                output_tokens: 3,
                request_tag: None,
            },
        }
    }
    #[test]
    fn canonicalization_signing_and_policy_are_deterministic() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let signed = sign(manifest(), "rotation-1", &key).unwrap();
        let keys = BTreeMap::from([("rotation-1".into(), key.verifying_key())]);
        verify(&signed, &keys).unwrap();
        let mut altered = signed.clone();
        altered.manifest.execution.output_tokens += 1;
        assert!(matches!(
            verify(&altered, &keys),
            Err(ProvenanceError::InvalidSignature)
        ));
        let policy = Policy {
            trusted_artifacts: vec![],
            ..Policy::default()
        };
        let report = evaluate_policy(&signed, &policy);
        assert!(!report.allowed);
        assert_eq!(report.findings[0].code, FindingCode::UntrustedArtifact);
    }
    #[test]
    fn canonical_order_ignores_input_vector_order() {
        let mut left = manifest();
        let mut right = manifest();
        left.parents = vec!["z".into(), "a".into()];
        right.parents = vec!["a".into(), "z".into()];
        assert_eq!(
            canonical_bytes(&left).unwrap(),
            canonical_bytes(&right).unwrap()
        );
    }
}
