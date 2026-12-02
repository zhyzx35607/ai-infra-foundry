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
/// Digest types 2 (SHA-256) and 4 (SHA-384) are supported.
pub fn ds_digest(
    owner_wire: &[u8],
    dnskey_rdata: &[u8],
    digest_type: u8,
) -> Result<Vec<u8>, CryptoError> {
    let algorithm = match digest_type {
        2 => &digest::SHA256,
        4 => &digest::SHA384,
        other => return Err(CryptoError::UnsupportedDigest(other)),
    };
    let mut ctx = digest::Context::new(algorithm);
    ctx.update(owner_wire);
    ctx.update(dnskey_rdata);
    Ok(ctx.finish().as_ref().to_vec())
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

/// Verify an RRSIG over already canonicalized signed data.
///
/// `dnskey_public_key` is the DNSKEY public-key field (without the four-byte
/// flags/protocol/algorithm header). Supported algorithms are 8 (RSA/SHA-256),
/// 13 (ECDSA P-256/SHA-256), and 15 (Ed25519).
pub fn verify_rrsig(
    algorithm: u8,
    dnskey_public_key: &[u8],
    signed_data: &[u8],
    signature_bytes: &[u8],
) -> Result<(), CryptoError> {
    match algorithm {
        8 => verify_rsa_sha256(dnskey_public_key, signed_data, signature_bytes),
        13 => verify_ecdsa_p256_sha256(dnskey_public_key, signed_data, signature_bytes),
        15 => {
            let key = signature::UnparsedPublicKey::new(&signature::ED25519, dnskey_public_key);
            key.verify(signed_data, signature_bytes).map_err(|_| {
                if dnskey_public_key.len() != 32 {
                    CryptoError::InvalidPublicKey
                } else {
                    CryptoError::InvalidSignature
                }
            })
        }
        other => Err(CryptoError::UnsupportedAlgorithm(other)),
    }
}

fn verify_rsa_sha256(key: &[u8], message: &[u8], sig: &[u8]) -> Result<(), CryptoError> {
    // RFC 3110 encodes the exponent length in one octet, or as zero followed by
    // a two-octet length. Bound lengths before handing components to ring.
    let Some(&first) = key.first() else {
        return Err(CryptoError::InvalidPublicKey);
    };
    let (exp_len, header_len): (usize, usize) = if first == 0 {
        if key.len() < 3 {
            return Err(CryptoError::InvalidPublicKey);
        }
        (usize::from(u16::from_be_bytes([key[1], key[2]])), 3)
    } else {
        (usize::from(first), 1)
    };
    let modulus_start = header_len
        .checked_add(exp_len)
        .ok_or(CryptoError::InvalidPublicKey)?;
    if exp_len == 0 || modulus_start >= key.len() || key.len() - modulus_start > 1024 {
        return Err(CryptoError::InvalidPublicKey);
    }
    let components = signature::RsaPublicKeyComponents {
        n: &key[modulus_start..],
        e: &key[header_len..modulus_start],
    };
    components
        .verify(&signature::RSA_PKCS1_2048_8192_SHA256, message, sig)
        .map_err(|_| CryptoError::InvalidSignature)
}

fn verify_ecdsa_p256_sha256(key: &[u8], message: &[u8], sig: &[u8]) -> Result<(), CryptoError> {
    if key.len() != 64 || sig.len() != 64 {
        return Err(CryptoError::InvalidPublicKey);
    }
    let uncompressed = [&[4u8][..], key].concat();
    let der = ecdsa_raw_to_der(sig)?;
    let public =
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, uncompressed);
    public
        .verify(message, &der)
        .map_err(|_| CryptoError::InvalidSignature)
}

fn ecdsa_raw_to_der(raw: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if raw.len() != 64 {
        return Err(CryptoError::InvalidSignature);
    }
    fn integer(bytes: &[u8]) -> Vec<u8> {
        let first_nonzero = bytes
            .iter()
            .position(|b| *b != 0)
            .unwrap_or(bytes.len() - 1);
        let value = &bytes[first_nonzero..];
        let mut out = Vec::with_capacity(value.len() + 1);
        if value[0] & 0x80 != 0 {
            out.push(0);
        }
        out.extend_from_slice(value);
        let mut encoded = vec![0x02, out.len() as u8];
        encoded.extend_from_slice(&out);
        encoded
    }
    let r = integer(&raw[..32]);
    let s = integer(&raw[32..]);
    let mut sequence = Vec::with_capacity(r.len() + s.len());
    sequence.extend_from_slice(&r);
    sequence.extend_from_slice(&s);
    if sequence.len() > 127 {
        return Err(CryptoError::InvalidSignature);
    }
    let mut der = vec![0x30, sequence.len() as u8];
    der.extend_from_slice(&sequence);
    Ok(der)
}
