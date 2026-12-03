use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

const ENVELOPE_VERSION: u32 = 1;
const DOMAIN: &[u8] = b"oci-signature-verifier/envelope\0";
const MAX_FIELD_BYTES: usize = 4096;

/// A detached signature over a specific OCI subject and repository identity.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SignatureEnvelope {
    pub version: u32,
    pub subject: String,
    pub repository: String,
    pub identity: String,
    pub key_id: String,
    pub signature: String,
}

/// A trust-root entry. The identity is an explicit key-to-principal binding.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrustedKey {
    pub key_id: String,
    pub identity: String,
    pub public_key: String,
}

/// Produce the v1 domain-separated signing input, excluding the signature itself.
///
/// Fields are encoded as length-prefixed UTF-8 byte strings, so their boundaries
/// are unambiguous and the exact bytes verified do not depend on JSON formatting.
pub fn signing_bytes(envelope: &SignatureEnvelope) -> Result<Vec<u8>, String> {
    if envelope.version != ENVELOPE_VERSION {
        return Err(format!(
            "unsupported signature envelope version {}",
            envelope.version
        ));
    }

    let mut message = Vec::with_capacity(DOMAIN.len() + 4 + 4 * 4 + 512);
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(&envelope.version.to_be_bytes());
    for (name, value) in [
        ("subject", envelope.subject.as_str()),
        ("repository", envelope.repository.as_str()),
        ("identity", envelope.identity.as_str()),
        ("key_id", envelope.key_id.as_str()),
    ] {
        let bytes = value.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_FIELD_BYTES {
            return Err(format!(
                "{name} must contain 1..={MAX_FIELD_BYTES} UTF-8 bytes"
            ));
        }
        let len = u32::try_from(bytes.len()).map_err(|_| format!("{name} is too long"))?;
        message.extend_from_slice(&len.to_be_bytes());
        message.extend_from_slice(bytes);
    }
    Ok(message)
}

/// Verify a v1 detached Ed25519 signature and its trusted key identity binding.
pub fn verify_signature(envelope: &SignatureEnvelope, key: &TrustedKey) -> Result<(), String> {
    if envelope.key_id != key.key_id {
        return Err("signature key_id does not match trusted key".into());
    }
    if envelope.identity != key.identity {
        return Err("signature identity does not match trusted key identity".into());
    }

    verify_signature_math(envelope, &key.public_key)
}

/// Verify only the Ed25519 signature equation, without interpreting the key's
/// trust, identity, or key-id binding. Callers must make those policy checks
/// separately before treating the signer as authorized.
pub fn verify_signature_math(
    envelope: &SignatureEnvelope,
    public_key_base64: &str,
) -> Result<(), String> {
    let message = signing_bytes(envelope)?;
    let public_key_bytes = STANDARD
        .decode(public_key_base64)
        .map_err(|_| "trusted public_key is not valid base64".to_string())?;
    let public_key_bytes: [u8; 32] = public_key_bytes
        .try_into()
        .map_err(|_| "trusted Ed25519 public_key must decode to 32 bytes".to_string())?;
    let verifying_key = VerifyingKey::from_bytes(&public_key_bytes)
        .map_err(|_| "trusted public_key is not a valid Ed25519 key".to_string())?;

    let signature_bytes = STANDARD
        .decode(&envelope.signature)
        .map_err(|_| "signature is not valid base64".to_string())?;
    let signature = Signature::from_slice(&signature_bytes)
        .map_err(|_| "Ed25519 signature must decode to 64 bytes".to_string())?;
    verifying_key
        .verify_strict(&message, &signature)
        .map_err(|_| "Ed25519 signature verification failed".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn signed_envelope(signing_key: &SigningKey) -> (SignatureEnvelope, TrustedKey) {
        let mut envelope = SignatureEnvelope {
            version: 1,
            subject: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .into(),
            repository: "registry.example/team/app".into(),
            identity: "spiffe://registry.example/ns/team/sa/release".into(),
            key_id: "release-key-1".into(),
            signature: String::new(),
        };
        envelope.signature = STANDARD.encode(
            signing_key
                .sign(&signing_bytes(&envelope).unwrap())
                .to_bytes(),
        );
        let key = TrustedKey {
            key_id: envelope.key_id.clone(),
            identity: envelope.identity.clone(),
            public_key: STANDARD.encode(signing_key.verifying_key().to_bytes()),
        };
        (envelope, key)
    }

    #[test]
    fn verifies_detached_signature_for_bound_fields() {
        let keypair = SigningKey::from_bytes(&[7; 32]);
        let (envelope, key) = signed_envelope(&keypair);
        assert_eq!(verify_signature(&envelope, &key), Ok(()));
    }

    #[test]
    fn rejects_tampered_payload_and_identity_binding() {
        let keypair = SigningKey::from_bytes(&[11; 32]);
        let (envelope, key) = signed_envelope(&keypair);

        let mut changed_subject = envelope.clone();
        changed_subject.subject.push('1');
        assert!(verify_signature(&changed_subject, &key).is_err());

        let mut wrong_identity = key.clone();
        wrong_identity.identity = "spiffe://registry.example/ns/team/sa/other".into();
        assert!(verify_signature(&envelope, &wrong_identity).is_err());
        assert_eq!(verify_signature_math(&envelope, &key.public_key), Ok(()));
    }

    #[test]
    fn rejects_unknown_version_before_verification() {
        let mut envelope = SignatureEnvelope {
            version: 2,
            subject: "sha256:abc".into(),
            repository: "r/app".into(),
            identity: "id".into(),
            key_id: "k".into(),
            signature: STANDARD.encode([0; 64]),
        };
        assert!(signing_bytes(&envelope)
            .unwrap_err()
            .contains("unsupported"));
        envelope.version = 1;
        assert!(signing_bytes(&envelope).is_ok());
    }
}
