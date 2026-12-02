//! Offline, fail-closed evaluation of signature and attestation metadata.
//! This crate parses evidence only; it does not verify cryptographic signatures.
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeSet, HashSet}, fmt};

pub const MAX_BUNDLE_BYTES: usize = 1_048_576;
pub const MAX_EVIDENCE_ITEMS: usize = 256;
pub const MAX_STRING_BYTES: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Artifact { pub digest: String, #[serde(default)] pub media_type: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SignerIdentity { pub issuer: String, pub subject: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SignatureEnvelope {
    pub id: String,
    pub artifact_digest: String,
    pub identity: SignerIdentity,
    /// Must be produced by a cryptographic verifier, never inferred from metadata.
    pub cryptographically_verified: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attestation { pub id: String, pub artifact_digest: String, pub predicate_type: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceBundle {
    pub artifact: Artifact,
    #[serde(default)] pub signatures: Vec<SignatureEnvelope>,
    #[serde(default)] pub attestations: Vec<Attestation>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct TrustedIdentity { pub issuer: String, pub subject: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default)] pub trusted_identities: BTreeSet<TrustedIdentity>,
    #[serde(default)] pub required_predicates: BTreeSet<String>,
    pub minimum_signers: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RejectionReason { InvalidArtifactDigest, InvalidEvidenceDigest, DigestMismatch, UnverifiedSignature, UntrustedIdentity, MissingPredicate, InsufficientSigners }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rejection { pub evidence_ref: Option<String>, pub reason: RejectionReason, pub detail: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Evaluation {
    pub accepted: bool,
    pub artifact_digest: String,
    pub accepted_signers: Vec<String>,
    pub accepted_attestations: Vec<String>,
    pub rejections: Vec<Rejection>,
}
#[derive(Debug)]
pub enum ParseError { TooLarge, InvalidJson(serde_json::Error), TooManyEvidence, InvalidField(&'static str), DuplicateId(String) }
impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "bundle exceeds {MAX_BUNDLE_BYTES} byte limit"),
            Self::InvalidJson(e) => write!(f, "invalid bundle JSON: {e}"),
            Self::TooManyEvidence => write!(f, "bundle exceeds evidence item limit"),
            Self::InvalidField(n) => write!(f, "invalid field: {n}"),
            Self::DuplicateId(id) => write!(f, "duplicate evidence id: {id}"),
        }
    }
}
impl std::error::Error for ParseError {}

/// Parse strict, size-bounded JSON. Unknown fields and ambiguous evidence IDs fail closed.
pub fn parse_bundle(input: &[u8]) -> Result<EvidenceBundle, ParseError> {
    if input.len() > MAX_BUNDLE_BYTES { return Err(ParseError::TooLarge); }
    let bundle: EvidenceBundle = serde_json::from_slice(input).map_err(ParseError::InvalidJson)?;
    if bundle.signatures.len().saturating_add(bundle.attestations.len()) > MAX_EVIDENCE_ITEMS { return Err(ParseError::TooManyEvidence); }
    validate_digest(&bundle.artifact.digest).map_err(|_| ParseError::InvalidField("artifact.digest"))?;
    if bundle.artifact.media_type.as_ref().is_some_and(|s| !valid_string(s)) { return Err(ParseError::InvalidField("artifact.media_type")); }
    let mut ids = HashSet::new();
    for sig in &bundle.signatures {
        validate_id(&sig.id)?;
        if !ids.insert(sig.id.as_str()) { return Err(ParseError::DuplicateId(sig.id.clone())); }
        validate_digest(&sig.artifact_digest).map_err(|_| ParseError::InvalidField("signature.artifact_digest"))?;
        if !valid_string(&sig.identity.issuer) { return Err(ParseError::InvalidField("signature.identity.issuer")); }
        if !valid_string(&sig.identity.subject) { return Err(ParseError::InvalidField("signature.identity.subject")); }
    }
    for att in &bundle.attestations {
        validate_id(&att.id)?;
        if !ids.insert(att.id.as_str()) { return Err(ParseError::DuplicateId(att.id.clone())); }
        validate_digest(&att.artifact_digest).map_err(|_| ParseError::InvalidField("attestation.artifact_digest"))?;
        if !valid_string(&att.predicate_type) { return Err(ParseError::InvalidField("attestation.predicate_type")); }
    }
    Ok(bundle)
}
fn valid_string(s: &str) -> bool { !s.is_empty() && s.len() <= MAX_STRING_BYTES && !s.chars().any(char::is_control) }
fn validate_id(s: &str) -> Result<(), ParseError> { if valid_string(s) { Ok(()) } else { Err(ParseError::InvalidField("evidence.id")) } }
fn validate_digest(s: &str) -> Result<(), ()> {
    let hex = s.strip_prefix("sha256:").ok_or(())?;
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) { Ok(()) } else { Err(()) }
}

/// Deterministic policy evaluation. Signer thresholds count distinct trusted identities.
pub fn evaluate(bundle: &EvidenceBundle, policy: &Policy) -> Evaluation {
    let mut signers = BTreeSet::new();
    let mut attestations = BTreeSet::new();
    let mut predicates = BTreeSet::new();
    let mut rejections = Vec::new();
    for sig in &bundle.signatures {
        let identity = TrustedIdentity { issuer: sig.identity.issuer.clone(), subject: sig.identity.subject.clone() };
        let failure = if validate_digest(&sig.artifact_digest).is_err() { Some((RejectionReason::InvalidEvidenceDigest, "signature digest is malformed".to_string())) }
        else if sig.artifact_digest != bundle.artifact.digest { Some((RejectionReason::DigestMismatch, "signature is bound to a different artifact digest".to_string())) }
        else if !sig.cryptographically_verified { Some((RejectionReason::UnverifiedSignature, "signature has no positive cryptographic verification result".to_string())) }
        else if !policy.trusted_identities.contains(&identity) { Some((RejectionReason::UntrustedIdentity, format!("untrusted signer {}:{}", identity.issuer, identity.subject))) }
        else { None };
        if let Some((reason, detail)) = failure { rejections.push(Rejection { evidence_ref: Some(sig.id.clone()), reason, detail }); }
        else { signers.insert(format!("{}:{}", identity.issuer, identity.subject)); }
    }
    for att in &bundle.attestations {
        let failure = if validate_digest(&att.artifact_digest).is_err() { Some((RejectionReason::InvalidEvidenceDigest, "attestation digest is malformed")) }
        else if att.artifact_digest != bundle.artifact.digest { Some((RejectionReason::DigestMismatch, "attestation is bound to a different artifact digest")) }
        else { None };
        if let Some((reason, detail)) = failure { rejections.push(Rejection { evidence_ref: Some(att.id.clone()), reason, detail: detail.into() }); }
        else { predicates.insert(att.predicate_type.clone()); attestations.insert(att.id.clone()); }
    }
    if validate_digest(&bundle.artifact.digest).is_err() { rejections.push(Rejection { evidence_ref: None, reason: RejectionReason::InvalidArtifactDigest, detail: "artifact digest is malformed".into() }); }
    for predicate in &policy.required_predicates {
        if !predicates.contains(predicate) { rejections.push(Rejection { evidence_ref: None, reason: RejectionReason::MissingPredicate, detail: format!("required predicate is absent: {predicate}") }); }
    }
    if signers.len() < policy.minimum_signers { rejections.push(Rejection { evidence_ref: None, reason: RejectionReason::InsufficientSigners, detail: format!("{} distinct trusted signers accepted; {} required", signers.len(), policy.minimum_signers) }); }
    Evaluation { accepted: rejections.is_empty(), artifact_digest: bundle.artifact.digest.clone(), accepted_signers: signers.into_iter().collect(), accepted_attestations: attestations.into_iter().collect(), rejections }
}

#[cfg(test)]
mod tests {
    use super::*;
    const D: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    fn policy() -> Policy { Policy { trusted_identities: [TrustedIdentity { issuer: "issuer".into(), subject: "builder".into() }].into_iter().collect(), required_predicates: ["https://example.test/slsa".into()].into_iter().collect(), minimum_signers: 1 } }
    fn bundle() -> EvidenceBundle { EvidenceBundle { artifact: Artifact { digest: D.into(), media_type: None }, signatures: vec![SignatureEnvelope { id: "sig-1".into(), artifact_digest: D.into(), identity: SignerIdentity { issuer: "issuer".into(), subject: "builder".into() }, cryptographically_verified: true }], attestations: vec![Attestation { id: "att-1".into(), artifact_digest: D.into(), predicate_type: "https://example.test/slsa".into() }] } }
    #[test] fn accepts_matching_verified_trusted_evidence() { let result = evaluate(&bundle(), &policy()); assert!(result.accepted); assert_eq!(result.accepted_signers, ["issuer:builder"]); }
    #[test] fn rejects_digest_identity_predicate_and_threshold_failures() {
        let mut b = bundle(); let mut p = policy();
        b.signatures[0].artifact_digest = format!("sha256:{}", "b".repeat(64));
        b.signatures[0].identity.subject = "intruder".into();
        b.attestations.clear(); p.minimum_signers = 2;
        let result = evaluate(&b, &p); assert!(!result.accepted);
        let reasons: BTreeSet<_> = result.rejections.iter().map(|r| format!("{:?}", r.reason)).collect();
        assert!(reasons.contains("DigestMismatch")); assert!(reasons.contains("MissingPredicate")); assert!(reasons.contains("InsufficientSigners"));
    }
    #[test] fn parser_rejects_malformed_duplicate_and_oversized_inputs() {
        assert!(parse_bundle(b"{").is_err());
        assert!(matches!(parse_bundle(&vec![b' '; MAX_BUNDLE_BYTES + 1]), Err(ParseError::TooLarge)));
        let raw = format!(r#"{{"artifact":{{"digest":"{D}"}},"signatures":[{{"id":"x","artifact_digest":"{D}","identity":{{"issuer":"i","subject":"s"}},"cryptographically_verified":true}},{{"id":"x","artifact_digest":"{D}","identity":{{"issuer":"i","subject":"s"}},"cryptographically_verified":true}}]}}"#);
        assert!(matches!(parse_bundle(raw.as_bytes()), Err(ParseError::DuplicateId(_))));
    }
}
