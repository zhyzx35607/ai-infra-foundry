use crate::manifest::ManifestVerification;
use crate::signature::{verify_signature_math, SignatureEnvelope, TrustedKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyBundle {
    pub version: u32,
    pub repository: String,
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub threshold: usize,
    pub repository_scopes: Vec<String>,
    pub trusted_keys: Vec<TrustedKey>,
    #[serde(default)]
    pub signatures: Option<Vec<SignatureEnvelope>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Valid,
    Invalid,
    Unknown,
    Expired,
    Authorized,
    Unauthorized,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Authorized,
    Rejected,
    Unknown,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: &'static str,
    pub status: CheckStatus,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct VerificationReport {
    pub schema_version: u32,
    pub subject_digest: String,
    pub media_type: String,
    pub structural_status: CheckStatus,
    pub cryptographic_validity: CheckStatus,
    pub policy_authorization: CheckStatus,
    pub decision: Decision,
    pub threshold: usize,
    pub cryptographically_valid_signatures: usize,
    pub valid_signatures: usize,
    pub findings: Vec<Finding>,
}

pub fn validate_policy(bundle: &PolicyBundle) -> Result<(), String> {
    if bundle.version != 1 {
        return Err(format!(
            "unsupported policy bundle version {}",
            bundle.version
        ));
    }
    if bundle.repository.is_empty() || bundle.repository.len() > 512 {
        return Err("repository must contain 1..=512 bytes".into());
    }
    if bundle.threshold == 0 {
        return Err("threshold must be at least one".into());
    }
    if bundle.trusted_keys.is_empty() || bundle.trusted_keys.len() > 1024 {
        return Err("trusted_keys must contain 1..=1024 roots".into());
    }
    if bundle.threshold > bundle.trusted_keys.len() {
        return Err("threshold exceeds the number of trusted roots".into());
    }
    if bundle.repository_scopes.is_empty() || bundle.repository_scopes.len() > 1024 {
        return Err("repository_scopes must contain 1..=1024 entries".into());
    }
    let mut key_ids = BTreeSet::new();
    for key in &bundle.trusted_keys {
        if key.key_id.is_empty() || !key_ids.insert(&key.key_id) {
            return Err("trusted root key ids must be non-empty and unique".into());
        }
        if key.identity.is_empty() {
            return Err(format!("trusted root {} has an empty identity", key.key_id));
        }
    }
    for scope in &bundle.repository_scopes {
        if scope.is_empty() || scope.len() > 512 || scope.contains('?') {
            return Err(format!("invalid repository scope {scope:?}"));
        }
        if scope.contains('*') && !scope.ends_with("/*") {
            return Err(format!(
                "repository scope wildcards are only allowed as a trailing /*: {scope}"
            ));
        }
        if scope.matches('*').count() > 1 {
            return Err(format!(
                "repository scope contains multiple wildcards: {scope}"
            ));
        }
    }
    if bundle.expires_at.is_some_and(|t| t <= 0) {
        return Err("expires_at must be a positive Unix timestamp".into());
    }
    if bundle.signatures.as_ref().is_some_and(|s| s.len() > 4096) {
        return Err("signature count exceeds 4096".into());
    }
    Ok(())
}

fn repository_is_scoped(repository: &str, scopes: &[String]) -> bool {
    scopes.iter().any(|scope| {
        if let Some(prefix) = scope.strip_suffix("/*") {
            repository
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/') && rest.len() > 1)
        } else {
            repository == scope
        }
    })
}

fn finding(code: &'static str, status: CheckStatus, message: impl Into<String>) -> Finding {
    Finding {
        code,
        status,
        message: message.into(),
    }
}

pub fn evaluate_policy(
    bundle: &PolicyBundle,
    manifest: &ManifestVerification,
    now_unix: i64,
) -> VerificationReport {
    let mut findings = Vec::new();
    if let Err(error) = validate_policy(bundle) {
        findings.push(finding("policy.invalid", CheckStatus::Unknown, error));
        return VerificationReport {
            schema_version: 1,
            subject_digest: manifest.digest.clone(),
            media_type: manifest.media_type.clone(),
            structural_status: CheckStatus::Valid,
            cryptographic_validity: CheckStatus::Unknown,
            policy_authorization: CheckStatus::Unknown,
            decision: Decision::Unknown,
            threshold: bundle.threshold,
            cryptographically_valid_signatures: 0,
            valid_signatures: 0,
            findings,
        };
    }

    let mut cryptographically_valid = 0usize;
    let mut math_failure = false;
    let mut valid_key_ids = BTreeSet::new();
    let roots: BTreeMap<&str, &TrustedKey> = bundle
        .trusted_keys
        .iter()
        .map(|k| (k.key_id.as_str(), k))
        .collect();
    match &bundle.signatures {
        None => findings.push(finding(
            "signature.missing",
            CheckStatus::Unknown,
            "signature list is absent",
        )),
        Some(signatures) if signatures.is_empty() => findings.push(finding(
            "signature.missing",
            CheckStatus::Unauthorized,
            "signature list is empty",
        )),
        Some(signatures) => {
            for envelope in signatures {
                let Some(root) = roots.get(envelope.key_id.as_str()) else {
                    findings.push(finding(
                        "signature.untrusted_key",
                        CheckStatus::Unauthorized,
                        format!("no trusted root for key {}", envelope.key_id),
                    ));
                    continue;
                };
                match verify_signature_math(envelope, &root.public_key) {
                    Err(error) => {
                        math_failure = true;
                        findings.push(finding(
                            "signature.invalid",
                            CheckStatus::Invalid,
                            format!("key {}: {error}", envelope.key_id),
                        ));
                    }
                    Ok(()) => {
                        cryptographically_valid += 1;
                        if envelope.identity != root.identity {
                            findings.push(finding(
                                "signature.identity_mismatch",
                                CheckStatus::Unauthorized,
                                format!(
                                    "key {} is trusted for identity {}, not {}",
                                    envelope.key_id, root.identity, envelope.identity
                                ),
                            ));
                        } else if envelope.subject != manifest.digest {
                            findings.push(finding(
                                "signature.subject_mismatch",
                                CheckStatus::Unauthorized,
                                format!(
                                    "key {} signed {}, expected {}",
                                    envelope.key_id, envelope.subject, manifest.digest
                                ),
                            ));
                        } else if envelope.repository != bundle.repository {
                            findings.push(finding(
                                "signature.repository_mismatch",
                                CheckStatus::Unauthorized,
                                format!(
                                    "signature repository {} does not match policy repository {}",
                                    envelope.repository, bundle.repository
                                ),
                            ));
                        } else {
                            valid_key_ids.insert(envelope.key_id.clone());
                        }
                    }
                }
            }
        }
    }
    let crypto_status = if cryptographically_valid > 0 {
        CheckStatus::Valid
    } else if math_failure {
        CheckStatus::Invalid
    } else {
        CheckStatus::Unknown
    };
    if cryptographically_valid > 0 {
        findings.push(finding(
            "signature.cryptographically_valid",
            CheckStatus::Valid,
            format!("{cryptographically_valid} signature(s) pass Ed25519 verification"),
        ));
    }

    let authorization = if let Some(expiry) = bundle.expires_at {
        if now_unix >= expiry {
            findings.push(finding(
                "policy.expired",
                CheckStatus::Expired,
                format!("policy expired at Unix timestamp {expiry}"),
            ));
            CheckStatus::Expired
        } else if !repository_is_scoped(&bundle.repository, &bundle.repository_scopes) {
            findings.push(finding(
                "policy.repository_out_of_scope",
                CheckStatus::Unauthorized,
                format!(
                    "repository {} is outside configured scopes",
                    bundle.repository
                ),
            ));
            CheckStatus::Unauthorized
        } else if valid_key_ids.len() < bundle.threshold {
            findings.push(finding(
                "policy.threshold_not_met",
                CheckStatus::Unauthorized,
                format!(
                    "{} distinct trusted signature(s) verify; threshold is {}",
                    valid_key_ids.len(),
                    bundle.threshold
                ),
            ));
            if bundle.signatures.is_none() {
                CheckStatus::Unknown
            } else {
                CheckStatus::Unauthorized
            }
        } else {
            findings.push(finding(
                "policy.authorized",
                CheckStatus::Authorized,
                format!(
                    "{} distinct trusted signatures meet threshold {}",
                    valid_key_ids.len(),
                    bundle.threshold
                ),
            ));
            CheckStatus::Authorized
        }
    } else {
        findings.push(finding(
            "policy.expiry_unknown",
            CheckStatus::Unknown,
            "policy has no expiry timestamp",
        ));
        CheckStatus::Unknown
    };
    let decision = match authorization {
        CheckStatus::Authorized => Decision::Authorized,
        CheckStatus::Unknown => Decision::Unknown,
        _ => Decision::Rejected,
    };
    VerificationReport {
        schema_version: 1,
        subject_digest: manifest.digest.clone(),
        media_type: manifest.media_type.clone(),
        structural_status: CheckStatus::Valid,
        cryptographic_validity: crypto_status,
        policy_authorization: authorization,
        decision,
        threshold: bundle.threshold,
        cryptographically_valid_signatures: cryptographically_valid,
        valid_signatures: valid_key_ids.len(),
        findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_are_exact_or_repository_prefixes() {
        let scopes = vec![
            "registry.test/team/*".to_owned(),
            "registry.test/public/image".to_owned(),
        ];
        assert!(repository_is_scoped("registry.test/team/api", &scopes));
        assert!(!repository_is_scoped("registry.test/teammate/api", &scopes));
        assert!(repository_is_scoped("registry.test/public/image", &scopes));
        assert!(!repository_is_scoped(
            "registry.test/public/image/child",
            &scopes
        ));
    }
}
