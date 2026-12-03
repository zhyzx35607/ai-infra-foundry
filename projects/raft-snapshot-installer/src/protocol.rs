use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_CHUNK_SIZE: usize = 1024 * 1024;
/// Prevent a small malicious manifest from claiming an impractically large hash table.
pub const MAX_CHUNKS: u64 = 1_000_000;
const SHA256_HEX_LEN: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotManifest {
    pub version: u16,
    pub snapshot_id: String,
    pub last_included_index: u64,
    pub last_included_term: u64,
    pub total_size: u64,
    pub chunk_size: u32,
    pub chunk_count: u64,
    /// Lowercase SHA-256 digest, in sequence order.
    pub chunk_hashes: Vec<String>,
    /// Lowercase SHA-256 digest of the complete snapshot byte stream.
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotChunk {
    pub snapshot_id: String,
    /// Zero-based sequence number.
    pub sequence: u64,
    pub bytes: Vec<u8>,
    /// Lowercase SHA-256 digest of `bytes`.
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    UnsupportedVersion(u16),
    InvalidSnapshotId,
    InvalidChunkSize,
    TooManyChunks(u64),
    InconsistentChunkCount,
    InvalidHash(&'static str),
    WrongSnapshotId,
    ChunkOutOfRange(u64),
    WrongChunkLength(u64),
    ChunkHashMismatch(u64),
    WrongDataLength,
    WholeDigestMismatch,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported snapshot protocol version {v}"),
            Self::InvalidSnapshotId => write!(f, "invalid snapshot id"),
            Self::InvalidChunkSize => {
                write!(f, "chunk size must be between 1 and {MAX_CHUNK_SIZE} bytes")
            }
            Self::TooManyChunks(n) => write!(f, "snapshot has too many chunks ({n})"),
            Self::InconsistentChunkCount => {
                write!(f, "chunk count does not match snapshot size and chunk size")
            }
            Self::InvalidHash(field) => {
                write!(f, "{field} must be a 64-character lowercase SHA-256 digest")
            }
            Self::WrongSnapshotId => write!(f, "chunk belongs to a different snapshot"),
            Self::ChunkOutOfRange(n) => write!(f, "chunk sequence {n} is outside the manifest"),
            Self::WrongChunkLength(n) => write!(f, "chunk {n} has an invalid length"),
            Self::ChunkHashMismatch(n) => write!(f, "chunk {n} failed its SHA-256 check"),
            Self::WrongDataLength => write!(f, "snapshot data length does not match its manifest"),
            Self::WholeDigestMismatch => {
                write!(f, "snapshot failed its whole-snapshot SHA-256 check")
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

impl SnapshotManifest {
    /// Build a manifest and its chunks from a byte stream. Chunk numbering starts at zero.
    pub fn build(
        bytes: &[u8],
        last_included_index: u64,
        last_included_term: u64,
        chunk_size: usize,
    ) -> Result<(Self, Vec<SnapshotChunk>), String> {
        if chunk_size == 0 || chunk_size > MAX_CHUNK_SIZE {
            return Err(ProtocolError::InvalidChunkSize.to_string());
        }
        let count = chunk_count(bytes.len() as u64, chunk_size as u32);
        if count > MAX_CHUNKS {
            return Err(ProtocolError::TooManyChunks(count).to_string());
        }

        let digest = digest_bytes(bytes);
        let snapshot_id = format!("{last_included_index}-{last_included_term}-{digest}");
        let chunk_hashes: Vec<_> = bytes.chunks(chunk_size).map(digest_bytes).collect();
        let manifest = Self {
            version: PROTOCOL_VERSION,
            snapshot_id,
            last_included_index,
            last_included_term,
            total_size: bytes.len() as u64,
            chunk_size: chunk_size as u32,
            chunk_count: count,
            chunk_hashes,
            digest,
        };
        manifest.validate()?;
        let chunks = make_chunks(&manifest, bytes)?;
        Ok((manifest, chunks))
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_typed().map_err(|error| error.to_string())
    }

    fn validate_typed(&self) -> Result<(), ProtocolError> {
        if self.version != PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion(self.version));
        }
        validate_hash(&self.digest, "whole-snapshot digest")?;
        if self.snapshot_id.is_empty()
            || self.snapshot_id.len() > 128
            || self.snapshot_id == "."
            || self.snapshot_id == ".."
            || !self
                .snapshot_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            || self.snapshot_id
                != format!(
                    "{}-{}-{}",
                    self.last_included_index, self.last_included_term, self.digest
                )
        {
            return Err(ProtocolError::InvalidSnapshotId);
        }
        if self.chunk_size == 0 || self.chunk_size as usize > MAX_CHUNK_SIZE {
            return Err(ProtocolError::InvalidChunkSize);
        }
        let expected = chunk_count(self.total_size, self.chunk_size);
        if expected > MAX_CHUNKS {
            return Err(ProtocolError::TooManyChunks(expected));
        }
        if self.chunk_count != expected || self.chunk_hashes.len() as u64 != self.chunk_count {
            return Err(ProtocolError::InconsistentChunkCount);
        }
        for hash in &self.chunk_hashes {
            validate_hash(hash, "chunk hash")?;
        }
        Ok(())
    }

    pub fn verify_chunk(&self, chunk: &SnapshotChunk) -> Result<(), ProtocolError> {
        self.validate_typed()?;
        if chunk.snapshot_id != self.snapshot_id {
            return Err(ProtocolError::WrongSnapshotId);
        }
        if chunk.sequence >= self.chunk_count {
            return Err(ProtocolError::ChunkOutOfRange(chunk.sequence));
        }
        let expected_len = self.expected_chunk_len(chunk.sequence);
        if chunk.bytes.len() != expected_len {
            return Err(ProtocolError::WrongChunkLength(chunk.sequence));
        }
        validate_hash(&chunk.hash, "chunk hash")?;
        let actual = digest_bytes(&chunk.bytes);
        if chunk.hash != actual || chunk.hash != self.chunk_hashes[chunk.sequence as usize] {
            return Err(ProtocolError::ChunkHashMismatch(chunk.sequence));
        }
        Ok(())
    }

    pub fn expected_chunk_len(&self, sequence: u64) -> usize {
        if sequence >= self.chunk_count {
            return 0;
        }
        if sequence + 1 < self.chunk_count {
            self.chunk_size as usize
        } else {
            (self.total_size - sequence * self.chunk_size as u64) as usize
        }
    }

    /// Verify a complete byte stream after transfer/reassembly.
    pub fn verify_snapshot(&self, bytes: &[u8]) -> Result<(), ProtocolError> {
        self.validate_typed()?;
        if bytes.len() as u64 != self.total_size {
            return Err(ProtocolError::WrongDataLength);
        }
        if digest_bytes(bytes) != self.digest {
            return Err(ProtocolError::WholeDigestMismatch);
        }
        for (sequence, data) in bytes.chunks(self.chunk_size as usize).enumerate() {
            if digest_bytes(data) != self.chunk_hashes[sequence] {
                return Err(ProtocolError::ChunkHashMismatch(sequence as u64));
            }
        }
        Ok(())
    }
}

/// Create chunks for an already validated manifest. This checks the complete input against
/// both the per-chunk hashes and the whole-snapshot digest before returning transport records.
pub fn make_chunks(
    manifest: &SnapshotManifest,
    bytes: &[u8],
) -> Result<Vec<SnapshotChunk>, String> {
    manifest
        .verify_snapshot(bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes
        .chunks(manifest.chunk_size as usize)
        .enumerate()
        .map(|(sequence, data)| SnapshotChunk {
            snapshot_id: manifest.snapshot_id.clone(),
            sequence: sequence as u64,
            bytes: data.to_vec(),
            hash: digest_bytes(data),
        })
        .collect())
}

/// Build a complete manifest and its transport chunks from a byte stream.
pub fn chunks_from_bytes(
    bytes: &[u8],
    last_included_index: u64,
    last_included_term: u64,
    chunk_size: usize,
) -> Result<(SnapshotManifest, Vec<SnapshotChunk>), String> {
    SnapshotManifest::build(bytes, last_included_index, last_included_term, chunk_size)
}

impl SnapshotChunk {
    pub fn new(snapshot_id: impl Into<String>, sequence: u64, bytes: Vec<u8>) -> Self {
        let hash = digest_bytes(&bytes);
        Self {
            snapshot_id: snapshot_id.into(),
            sequence,
            bytes,
            hash,
        }
    }
}

pub fn digest_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    encode_hex(&digest)
}

fn chunk_count(total_size: u64, chunk_size: u32) -> u64 {
    if total_size == 0 {
        0
    } else {
        1 + (total_size - 1) / chunk_size as u64
    }
}

fn validate_hash(value: &str, field: &'static str) -> Result<(), ProtocolError> {
    if value.len() != SHA256_HEX_LEN
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ProtocolError::InvalidHash(field));
    }
    Ok(())
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_are_bounded_ordered_and_individually_verifiable() {
        let data = b"abcdefghij";
        let (manifest, chunks) = SnapshotManifest::build(data, 23, 7, 4).unwrap();
        assert_eq!(manifest.chunk_count, 3);
        assert_eq!(
            chunks.iter().map(|c| c.sequence).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert!(chunks.iter().all(|chunk| chunk.bytes.len() <= 4));
        for chunk in chunks.iter().rev() {
            manifest.verify_chunk(chunk).unwrap();
        }
        manifest.verify_snapshot(data).unwrap();
    }

    #[test]
    fn rejects_modified_and_malformed_transfers() {
        let (manifest, mut chunks) = SnapshotManifest::build(b"snapshot", 8, 3, 3).unwrap();
        chunks[1].bytes[0] ^= 1;
        assert!(matches!(
            manifest.verify_chunk(&chunks[1]),
            Err(ProtocolError::ChunkHashMismatch(1))
        ));

        let mut invalid = manifest.clone();
        invalid.chunk_size = MAX_CHUNK_SIZE as u32 + 1;
        assert_eq!(
            invalid.validate(),
            Err(ProtocolError::InvalidChunkSize.to_string())
        );

        let mut traversal = manifest.clone();
        traversal.snapshot_id = "..".to_owned();
        assert!(traversal.validate().is_err());
    }

    #[test]
    fn empty_snapshot_has_valid_manifest_and_no_chunks() {
        let (manifest, chunks) = SnapshotManifest::build(b"", 0, 0, 1024).unwrap();
        assert!(chunks.is_empty());
        assert_eq!(manifest.chunk_count, 0);
        manifest.verify_snapshot(b"").unwrap();
    }
}
