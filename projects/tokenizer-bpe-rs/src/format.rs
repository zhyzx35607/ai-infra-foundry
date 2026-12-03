//! Portable, checksummed serialization for tokenizer artifacts.

use crate::Artifact;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::error::Error;
use std::fmt;
use std::io::{Read, Write};

const ENVELOPE_FORMAT: &str = "byte-level-bpe-artifact";
const ENVELOPE_VERSION: u32 = 1;
const CHECKSUM_PREFIX: &str = "sha256:";

/// An artifact parsing, validation, or writing failure.
#[derive(Debug)]
pub struct FormatError(String);

impl FormatError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for FormatError {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    version: u32,
    checksum: String,
    payload: Artifact,
}

/// Write a compact deterministic JSON artifact with a SHA-256 payload checksum.
pub fn save<W: Write>(artifact: &Artifact, mut writer: W) -> Result<(), FormatError> {
    artifact.validate().map_err(FormatError::new)?;
    let payload = serde_json::to_vec(artifact)
        .map_err(|error| FormatError::new(format!("cannot serialize artifact: {error}")))?;
    let checksum = checksum(&payload);
    let envelope = Envelope {
        format: ENVELOPE_FORMAT.to_owned(),
        version: ENVELOPE_VERSION,
        checksum: format!("{CHECKSUM_PREFIX}{checksum}"),
        payload: artifact.clone(),
    };

    serde_json::to_writer(&mut writer, &envelope)
        .map_err(|error| FormatError::new(format!("cannot write artifact: {error}")))?;
    writer
        .write_all(b"\n")
        .map_err(|error| FormatError::new(format!("cannot finish artifact: {error}")))
}

/// Read and strictly validate a checksummed JSON artifact.
pub fn load<R: Read>(reader: R) -> Result<Artifact, FormatError> {
    let envelope: Envelope = serde_json::from_reader(reader)
        .map_err(|error| FormatError::new(format!("malformed artifact JSON: {error}")))?;

    if envelope.format != ENVELOPE_FORMAT || envelope.version != ENVELOPE_VERSION {
        return Err(FormatError::new(
            "unsupported artifact envelope format or version",
        ));
    }
    envelope.payload.validate().map_err(FormatError::new)?;

    let supplied = envelope
        .checksum
        .strip_prefix(CHECKSUM_PREFIX)
        .ok_or_else(|| FormatError::new("unsupported artifact checksum algorithm"))?;
    let expected = checksum(&serde_json::to_vec(&envelope.payload).map_err(|error| {
        FormatError::new(format!("cannot serialize artifact payload: {error}"))
    })?);
    if supplied.len() != 64
        || !supplied
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(FormatError::new("malformed SHA-256 checksum"));
    }
    if supplied != expected {
        return Err(FormatError::new("artifact checksum mismatch"));
    }

    Ok(envelope.payload)
}

fn checksum(payload: &[u8]) -> String {
    let digest = Sha256::digest(payload);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push(HEX[usize::from(byte >> 4)] as char);
        encoded.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    encoded
}
