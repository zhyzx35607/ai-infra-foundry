//! DNSSEC digest and signature primitives.
//!
//! The caller is responsible for constructing the RFC 4034 canonical signed
//! data and DNSKEY RDATA. This module only performs bounded primitive work.

use ring::{digest, signature};

/// Algorithms implemented by this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    UnsupportedAlgorithm(u8),
    UnsupportedDigest(u8),
    InvalidPublicKey,
    InvalidSignature,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedAlgorithm(n) => write!(f, "unsupported DNSSEC algorithm {n}"),
            Self::UnsupportedDigest(n) => write!(f, "unsupported DS digest type {n}"),
            Self::InvalidPublicKey => f.write_str("malformed or invalid DNSKEY public key"),
            Self::InvalidSignature => f.write_str("signature verification failed"),
        }
    }
}

impl std::error::Error for CryptoError {}

/// Compute a DS digest over canonical owner wire-format name and DNSKEY RDATA.
/// Digest types 1 (SHA-1), 2 (SHA-256), and 4 (SHA-384) are supported.
pub fn ds_digest(
    owner_wire: &[u8],
    dnskey_rdata: &[u8],
    digest_type: u8,
) -> Result<Vec<u8>, CryptoError> {
    let algorithm = match digest_type {
        1 => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        2 => &digest::SHA256,
        4 => &digest::SHA384,
        other => return Err(CryptoError::UnsupportedDigest(other)),
    };
    let mut ctx = digest::Context::new(algorithm);
    ctx.update(owner_wire);
    ctx.update(dnskey_rdata);
    Ok(ctx.finish().as_ref().to_vec())
}

/// Compare DS digests without data-dependent early exit.
pub fn digest_matches(expected: &[u8], actual: &[u8]) -> bool {
    if expected.len() != actual.len() {
        return false;
    }

    // ring 0.17 exposes its constant-time byte comparison under this
    // deprecated compatibility module. The digest lengths are public, and
    // equal-length contents are compared without an early exit.
    #[allow(deprecated)]
    ring::constant_time::verify_slices_are_equal(expected, actual).is_ok()
}

/// Compute the RFC 4034 DNSKEY key tag from the complete DNSKEY RDATA.
pub fn key_tag(dnskey_rdata: &[u8]) -> u16 {
    let sum = dnskey_rdata
        .iter()
        .enumerate()
        .fold(0u32, |sum, (index, byte)| {
            sum + if index & 1 == 0 {
                u32::from(*byte) << 8
            } else {
                u32::from(*byte)
            }
        });
    ((sum + ((sum >> 16) & 0xffff)) & 0xffff) as u16
}

/// Return whether this module implements a DNSSEC signature algorithm.
pub fn is_supported_algorithm(algorithm: u8) -> bool {
    matches!(algorithm, 8 | 10 | 13 | 15)
}

/// Verify an RRSIG over already canonicalized signed data.
///
/// `dnskey_public_key` is the DNSKEY public-key field (without the four-byte
/// flags/protocol/algorithm header).
pub fn verify_rrsig(
    algorithm: u8,
    dnskey_public_key: &[u8],
    signed_data: &[u8],
    signature_bytes: &[u8],
) -> Result<(), CryptoError> {
    match algorithm {
        8 => verify_rsa(
            dnskey_public_key,
            signed_data,
            signature_bytes,
            &signature::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY,
        ),
        10 => verify_rsa(
            dnskey_public_key,
            signed_data,
            signature_bytes,
            &signature::RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY,
        ),
        13 => verify_ecdsa_p256_sha256(dnskey_public_key, signed_data, signature_bytes),
        15 => {
            if dnskey_public_key.len() != 32 {
                return Err(CryptoError::InvalidPublicKey);
            }
            if signature_bytes.len() != 64 {
                return Err(CryptoError::InvalidSignature);
            }
            let key = signature::UnparsedPublicKey::new(&signature::ED25519, dnskey_public_key);
            key.verify(signed_data, signature_bytes)
                .map_err(|_| CryptoError::InvalidSignature)
        }
        other => Err(CryptoError::UnsupportedAlgorithm(other)),
    }
}

fn verify_rsa(
    key: &[u8],
    message: &[u8],
    sig: &[u8],
    parameters: &'static signature::RsaParameters,
) -> Result<(), CryptoError> {
    // RFC 3110 encodes the exponent length in one octet, or as zero followed by
    // a two-octet length. Keep both components bounded before handing them to
    // ring, and reject non-canonical or unsupported exponent encodings.
    let Some(&first) = key.first() else {
        return Err(CryptoError::InvalidPublicKey);
    };
    let (exp_len, header_len): (usize, usize) = if first == 0 {
        if key.len() < 3 {
            return Err(CryptoError::InvalidPublicKey);
        }
        let exp_len = usize::from(u16::from_be_bytes([key[1], key[2]]));
        if exp_len < 256 {
            return Err(CryptoError::InvalidPublicKey);
        }
        (exp_len, 3)
    } else {
        (usize::from(first), 1)
    };
    let modulus_start = header_len
        .checked_add(exp_len)
        .ok_or(CryptoError::InvalidPublicKey)?;
    if exp_len == 0 || exp_len > 5 || modulus_start >= key.len() || key.len() - modulus_start > 1024
    {
        return Err(CryptoError::InvalidPublicKey);
    }
    let exponent = &key[header_len..modulus_start];
    let modulus = &key[modulus_start..];
    if exponent[0] == 0 || modulus[0] == 0 || modulus[modulus.len() - 1] & 1 == 0 {
        return Err(CryptoError::InvalidPublicKey);
    }
    let exponent_value = exponent
        .iter()
        .fold(0u64, |value, byte| (value << 8) | u64::from(*byte));
    if !(3..=(1u64 << 33) - 1).contains(&exponent_value) || exponent_value & 1 == 0 {
        return Err(CryptoError::InvalidPublicKey);
    }
    let modulus_bits = modulus.len() * 8 - modulus[0].leading_zeros() as usize;
    if !(1024..=8192).contains(&modulus_bits) {
        return Err(CryptoError::InvalidPublicKey);
    }

    let components = signature::RsaPublicKeyComponents {
        n: modulus,
        e: exponent,
    };
    components
        .verify(parameters, message, sig)
        .map_err(|_| CryptoError::InvalidSignature)
}

fn verify_ecdsa_p256_sha256(key: &[u8], message: &[u8], sig: &[u8]) -> Result<(), CryptoError> {
    if key.len() != 64 {
        return Err(CryptoError::InvalidPublicKey);
    }
    if sig.len() != 64 {
        return Err(CryptoError::InvalidSignature);
    }
    let mut uncompressed = [0u8; 65];
    uncompressed[0] = 4;
    uncompressed[1..].copy_from_slice(key);
    let public =
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, uncompressed);
    public
        .verify(message, sig)
        .map_err(|_| CryptoError::InvalidSignature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
    };

    #[test]
    fn verifies_locally_generated_dnssec_ecdsa_and_rejects_mutation() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let public_key = pair.public_key().as_ref();
        assert_eq!(public_key[0], 4, "ring returns uncompressed X9.62 keys");
        let message = b"canonical DNSSEC signed data";
        let signature = pair.sign(&rng, message).unwrap();

        verify_rrsig(13, &public_key[1..], message, signature.as_ref()).unwrap();
        let mut broken = signature.as_ref().to_vec();
        broken[0] ^= 1;
        assert_eq!(
            verify_rrsig(13, &public_key[1..], message, &broken),
            Err(CryptoError::InvalidSignature)
        );
    }

    #[test]
    fn computes_supported_ds_digests_and_rejects_unknown_types() {
        for (digest_type, expected_length) in [(1, 20), (2, 32), (4, 48)] {
            let digest = ds_digest(b"wire owner", b"DNSKEY RDATA", digest_type).unwrap();
            assert_eq!(digest.len(), expected_length);
            assert!(digest_matches(&digest, &digest));
            let mut changed = digest.clone();
            changed[0] ^= 1;
            assert!(!digest_matches(&digest, &changed));
        }
        assert_eq!(
            ds_digest(b"owner", b"key", 3),
            Err(CryptoError::UnsupportedDigest(3))
        );
    }
}
