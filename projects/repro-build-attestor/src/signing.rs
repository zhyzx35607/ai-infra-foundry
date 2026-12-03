use ed25519_dalek::{Signature as DalekSignature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

const ALGORITHM: &str = "ed25519";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Signature {
    pub algorithm: String,
    /// Lowercase hexadecimal encoding of the 32-byte Ed25519 public key.
    pub public_key: String,
    /// Lowercase hexadecimal encoding of the 64-byte Ed25519 signature.
    pub value: String,
}

/// Signs `payload` with a 32-byte Ed25519 seed encoded as 64 hexadecimal characters.
pub fn sign(payload: &[u8], seed_hex: &str) -> Result<Signature, String> {
    let seed = decode_hex(seed_hex)?;
    let seed: [u8; 32] = seed
        .try_into()
        .map_err(|_| "Ed25519 seed must be exactly 32 bytes (64 hex characters)".to_owned())?;
    let signing_key = SigningKey::from_bytes(&seed);
    let signed = ed25519_dalek::Signer::sign(&signing_key, payload);

    Ok(Signature {
        algorithm: ALGORITHM.to_owned(),
        public_key: encode_hex(&signing_key.verifying_key().to_bytes()),
        value: encode_hex(&signed.to_bytes()),
    })
}

/// Verifies a signature and rejects malformed encodings or unsupported algorithms.
pub fn verify(payload: &[u8], signature: &Signature) -> Result<(), String> {
    if signature.algorithm != ALGORITHM {
        return Err(format!(
            "unsupported signature algorithm: {}",
            signature.algorithm
        ));
    }

    let key_bytes = decode_hex(&signature.public_key)?;
    let key_bytes: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| "Ed25519 public key must be exactly 32 bytes".to_owned())?;
    let verifying_key = VerifyingKey::from_bytes(&key_bytes)
        .map_err(|error| format!("invalid Ed25519 public key: {error}"))?;

    let signature_bytes = decode_hex(&signature.value)?;
    let dalek_signature = DalekSignature::from_slice(&signature_bytes)
        .map_err(|error| format!("invalid Ed25519 signature: {error}"))?;
    verifying_key
        .verify_strict(payload, &dalek_signature)
        .map_err(|_| "signature verification failed".to_owned())
}

fn decode_hex(value: &str) -> Result<Vec<u8>, String> {
    if !value.len().is_multiple_of(2) {
        return Err("hexadecimal value must contain an even number of characters".to_owned());
    }
    value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let high = hex_nibble(pair[0])?;
            let low = hex_nibble(pair[1])?;
            Ok((high << 4) | low)
        })
        .collect()
}

fn hex_nibble(value: u8) -> Result<u8, String> {
    match value {
        b'0'..=b'9' => Ok(value - b'0'),
        b'a'..=b'f' => Ok(value - b'a' + 10),
        b'A'..=b'F' => Ok(value - b'A' + 10),
        _ => Err("hexadecimal value contains a non-hex character".to_owned()),
    }
}

fn encode_hex(value: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(value.len() * 2);
    for byte in value {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{sign, verify, Signature};

    const SEED: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn signs_and_verifies_payload() {
        let signature = sign(b"canonical attestation", SEED).expect("valid seed");
        assert_eq!(signature.algorithm, "ed25519");
        assert_eq!(signature.public_key.len(), 64);
        assert_eq!(signature.value.len(), 128);
        verify(b"canonical attestation", &signature).expect("valid signature");
        assert!(verify(b"changed attestation", &signature).is_err());
    }

    #[test]
    fn rejects_malformed_keys_and_unsupported_algorithms() {
        assert!(sign(b"payload", "01").is_err());
        assert!(sign(b"payload", &format!("{}z", "0".repeat(63))).is_err());
        let mut signature = sign(b"payload", SEED).expect("valid seed");
        signature.algorithm = "unknown".to_owned();
        assert!(verify(b"payload", &signature).is_err());

        let malformed = Signature {
            algorithm: "ed25519".to_owned(),
            public_key: "00".to_owned(),
            value: "00".repeat(64),
        };
        assert!(verify(b"payload", &malformed).is_err());
    }
}
