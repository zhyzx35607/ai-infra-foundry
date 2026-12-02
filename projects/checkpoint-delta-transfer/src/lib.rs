use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::UNIX_EPOCH;

const WINDOW: usize = 64;
const READ_BUFFER: usize = 64 * 1024;
const DEFAULT_MAX_INPUT: u64 = 1 << 40;
const DEFAULT_MAX_CHUNKS: usize = 4_000_000;

#[derive(Debug)]
pub struct Error(String);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self(e.to_string())
    }
}
fn err<T>(s: impl Into<String>) -> Result<T, Error> {
    Err(Error(s.into()))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ChunkingConfig {
    pub min: u32,
    pub average: u32,
    pub max: u32,
}
impl Default for ChunkingConfig {
    fn default() -> Self {
        Self {
            min: 16 * 1024,
            average: 64 * 1024,
            max: 256 * 1024,
        }
    }
}
impl ChunkingConfig {
    pub fn validate(self) -> Result<Self, Error> {
        if self.min == 0 || self.min > self.average || self.average > self.max {
            return err("chunk sizes must satisfy 0 < min <= average <= max");
        }
        if !self.average.is_power_of_two() {
            return err("average chunk size must be a power of two");
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    pub digest: String,
    pub length: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceIdentity {
    pub name: String,
    pub size: u64,
    pub modified_unix_ns: Option<u128>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub algorithm: String,
    pub chunking: ChunkingConfig,
    pub source: SourceIdentity,
    pub digest: String,
    pub chunks: Vec<Chunk>,
}

#[derive(Clone, Copy)]
pub struct Limits {
    pub max_input_bytes: u64,
    pub max_chunks: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: DEFAULT_MAX_INPUT,
            max_chunks: DEFAULT_MAX_CHUNKS,
        }
    }
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}
fn digest(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}
fn identity(path: &Path, size: u64) -> Result<SourceIdentity, Error> {
    let meta = std::fs::metadata(path)?;
    let modified_unix_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());
    Ok(SourceIdentity {
        name: path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("input")
            .to_string(),
        size,
        modified_unix_ns,
    })
}

// A 64-byte buzhash rolling fingerprint gives stable boundaries across insertions.
const TABLE: [u64; 256] = make_table();
const fn make_table() -> [u64; 256] {
    let mut a = [0u64; 256];
    let mut x = 0x9e3779b97f4a7c15u64;
    let mut i = 0;
    while i < 256 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        a[i] = x;
        i += 1;
    }
    a
}
fn rol(v: u64, n: u32) -> u64 {
    v.rotate_left(n)
}

pub fn create_manifest<R: Read>(
    mut reader: R,
    source: SourceIdentity,
    config: ChunkingConfig,
    limits: Limits,
) -> Result<Manifest, Error> {
    let config = config.validate()?;
    let mask = u64::from(config.average - 1);
    let mut chunks = Vec::new();
    let mut chunk = Vec::with_capacity(config.max as usize);
    let mut whole = Sha256::new();
    let mut ring = [0u8; WINDOW];
    let mut filled = 0usize;
    let mut cursor = 0usize;
    let mut hash = 0u64;
    let mut total = 0u64;
    let mut buf = [0u8; READ_BUFFER];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or_else(|| Error("input size overflow".into()))?;
        if total > limits.max_input_bytes {
            return err("input exceeds max_input_bytes");
        }
        whole.update(&buf[..n]);
        for &b in &buf[..n] {
            if filled < WINDOW {
                hash = rol(hash, 1) ^ TABLE[b as usize];
                ring[cursor] = b;
                cursor = (cursor + 1) % WINDOW;
                filled += 1;
            } else {
                let old = ring[cursor];
                ring[cursor] = b;
                cursor = (cursor + 1) % WINDOW;
                hash = rol(hash, 1) ^ TABLE[b as usize] ^ rol(TABLE[old as usize], WINDOW as u32);
            }
            chunk.push(b);
            let len = chunk.len();
            if len >= config.min as usize && ((hash & mask) == 0 || len >= config.max as usize) {
                if chunks.len() >= limits.max_chunks {
                    return err("chunk count exceeds max_chunks");
                }
                chunks.push(Chunk {
                    digest: digest(&chunk),
                    length: len as u32,
                });
                chunk.clear();
            }
        }
    }
    if !chunk.is_empty() {
        if chunks.len() >= limits.max_chunks {
            return err("chunk count exceeds max_chunks");
        }
        chunks.push(Chunk {
            digest: digest(&chunk),
            length: chunk.len() as u32,
        });
    }
    if source.size != total {
        return err(format!(
            "source identity size {} does not match input size {total}",
            source.size
        ));
    }
    Ok(Manifest {
        version: 1,
        algorithm: "sha256+buzhash64-v1".into(),
        chunking: config,
        source,
        digest: hex(&whole.finalize()),
        chunks,
    })
}

pub fn manifest_file(
    path: &Path,
    config: ChunkingConfig,
    limits: Limits,
) -> Result<Manifest, Error> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    create_manifest(file, identity(path, size)?, config, limits)
}

pub fn validate_manifest(m: &Manifest, limits: Limits) -> Result<(), Error> {
    if m.version != 1 || m.algorithm != "sha256+buzhash64-v1" {
        return err("unsupported manifest version or algorithm");
    }
    m.chunking.validate()?;
    if m.source.size > limits.max_input_bytes {
        return err("manifest source exceeds max_input_bytes");
    }
    if m.chunks.len() > limits.max_chunks {
        return err("manifest chunk count exceeds max_chunks");
    }
    let mut total = 0u64;
    for c in &m.chunks {
        if c.length == 0 || c.length > m.chunking.max {
            return err("manifest has invalid chunk length");
        }
        if c.digest.len() != 64
            || !c
                .digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return err("manifest has invalid chunk digest");
        }
        total = total
            .checked_add(c.length as u64)
            .ok_or_else(|| Error("manifest length overflow".into()))?;
    }
    if total != m.source.size
        || (m.source.size == 0 && !m.chunks.is_empty())
        || (m.source.size > 0 && m.chunks.is_empty())
    {
        return err("manifest chunk lengths do not match source size");
    }
    if m.digest.len() != 64
        || !m
            .digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return err("invalid source digest");
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct Plan {
    pub version: u32,
    pub source_digest: String,
    pub destination_digest: String,
    pub source_bytes: u64,
    pub reusable_bytes: u64,
    pub transfer_bytes: u64,
    pub chunks: Vec<PlanChunk>,
}
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlanChunk {
    Reuse {
        source_index: usize,
        destination_index: usize,
        digest: String,
        length: u32,
    },
    Transfer {
        source_index: usize,
        digest: String,
        length: u32,
    },
}

pub fn plan(source: &Manifest, destination: &Manifest, limits: Limits) -> Result<Plan, Error> {
    validate_manifest(source, limits)?;
    validate_manifest(destination, limits)?;
    let mut available: HashMap<(&str, u32), Vec<usize>> = HashMap::new();
    for (i, c) in destination.chunks.iter().enumerate() {
        available.entry((&c.digest, c.length)).or_default().push(i);
    }
    let mut chunks = Vec::with_capacity(source.chunks.len());
    let mut reusable = 0u64;
    let mut transfer = 0u64;
    for (i, c) in source.chunks.iter().enumerate() {
        if let Some(indices) = available.get_mut(&(c.digest.as_str(), c.length)) {
            if let Some(j) = indices.pop() {
                reusable += c.length as u64;
                chunks.push(PlanChunk::Reuse {
                    source_index: i,
                    destination_index: j,
                    digest: c.digest.clone(),
                    length: c.length,
                });
                continue;
            }
        }
        transfer += c.length as u64;
        chunks.push(PlanChunk::Transfer {
            source_index: i,
            digest: c.digest.clone(),
            length: c.length,
        });
    }
    Ok(Plan {
        version: 1,
        source_digest: source.digest.clone(),
        destination_digest: destination.digest.clone(),
        source_bytes: source.source.size,
        reusable_bytes: reusable,
        transfer_bytes: transfer,
        chunks,
    })
}

pub fn verify<R: Read>(mut reader: R, m: &Manifest, limits: Limits) -> Result<(), Error> {
    validate_manifest(m, limits)?;
    let mut whole = Sha256::new();
    let mut buf = [0u8; READ_BUFFER];
    let mut current = Vec::new();
    let mut total = 0u64;
    for (idx, c) in m.chunks.iter().enumerate() {
        current.clear();
        current.resize(c.length as usize, 0);
        reader
            .read_exact(&mut current)
            .map_err(|e| Error(format!("truncated chunk {idx}: {e}")))?;
        whole.update(&current);
        total += c.length as u64;
        if digest(&current) != c.digest {
            return err(format!("chunk {idx} digest mismatch"));
        }
    }
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limits.max_input_bytes {
            return err("input exceeds max_input_bytes");
        }
        whole.update(&buf[..n]);
    }
    if total != m.source.size {
        return err("verified input size differs from manifest");
    }
    if hex(&whole.finalize()) != m.digest {
        return err("source digest mismatch");
    }
    Ok(())
}
