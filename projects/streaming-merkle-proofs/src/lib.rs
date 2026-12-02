use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::{BufRead, Read, Seek, SeekFrom};

pub const FORMAT_VERSION: u8 = 1;
pub const DEFAULT_MAX_RECORDS: u64 = 100_000_000;
pub const MAX_PROOF_DEPTH: usize = 64;
pub const MAX_ENCODED_PROOF_BYTES: usize = 16 * 1024;
pub type Hash = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MerkleError {
    Io(String),
    Invalid(String),
    Limit(String),
}
impl fmt::Display for MerkleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(s) | Self::Invalid(s) | Self::Limit(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for MerkleError {}
impl From<std::io::Error> for MerkleError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

fn leaf_hash(record: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update(b"streaming-merkle-leaf-v1\0");
    h.update((record.len() as u64).to_be_bytes());
    h.update(record);
    h.finalize().into()
}
fn node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut h = Sha256::new();
    h.update(b"streaming-merkle-node-v1\0");
    h.update(left);
    h.update(right);
    h.finalize().into()
}
fn empty_hash() -> Hash {
    Sha256::digest(b"streaming-merkle-empty-v1\0").into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Root {
    pub version: u8,
    pub leaf_count: u64,
    pub root: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Proof {
    pub version: u8,
    pub leaf_count: u64,
    pub index: u64,
    pub leaf: String,
    pub siblings: Vec<String>,
}

#[derive(Clone)]
pub struct Builder {
    frontier: Vec<Option<Hash>>,
    count: u64,
    max_records: u64,
}
impl Builder {
    pub fn new(max_records: u64) -> Result<Self, MerkleError> {
        if max_records == 0 {
            return Err(MerkleError::Limit("record limit must be positive".into()));
        }
        Ok(Self {
            frontier: Vec::new(),
            count: 0,
            max_records,
        })
    }
    pub fn push(&mut self, record: &[u8]) -> Result<(), MerkleError> {
        if self.count >= self.max_records {
            return Err(MerkleError::Limit("record limit exceeded".into()));
        }
        let mut h = leaf_hash(record);
        let mut level = 0usize;
        while level < self.frontier.len() && self.frontier[level].is_some() {
            h = node_hash(&self.frontier[level].take().expect("checked"), &h);
            level += 1;
        }
        if level == self.frontier.len() {
            self.frontier.push(Some(h));
        } else {
            self.frontier[level] = Some(h);
        }
        self.count = self
            .count
            .checked_add(1)
            .ok_or_else(|| MerkleError::Limit("record count overflow".into()))?;
        Ok(())
    }
    pub fn count(&self) -> u64 {
        self.count
    }
    pub fn finish(&self) -> Root {
        let mut acc: Option<(Hash, usize)> = None;
        for (level, item) in self.frontier.iter().enumerate() {
            if let Some(left) = item {
                acc = Some(match acc {
                    None => (*left, level),
                    Some((right, mut right_level)) => {
                        while right_level < level {
                            right_level += 1;
                        }
                        (node_hash(left, &right), level + 1)
                    }
                });
            }
        }
        let root = acc.map(|(h, _)| h).unwrap_or_else(empty_hash);
        Root {
            version: FORMAT_VERSION,
            leaf_count: self.count,
            root: hex::encode(root),
        }
    }
}

pub fn build<R: BufRead>(reader: R, max_records: u64) -> Result<Root, MerkleError> {
    let mut b = Builder::new(max_records)?;
    for line in reader.split(b'\n') {
        let line = line?;
        if line.is_empty() && b.count() == 0 { /* empty file is zero leaves; blank lines otherwise are records */
        } else {
            b.push(&line)?;
        }
    }
    Ok(b.finish())
}

pub fn build_proof<R: BufRead + Seek>(
    mut reader: R,
    index: u64,
    max_records: u64,
) -> Result<Proof, MerkleError> {
    let mut count = 0u64;
    let mut leaf = None;
    for line in reader.by_ref().split(b'\n') {
        let line = line?;
        if line.is_empty() && count == 0 {
            continue;
        }
        if count >= max_records {
            return Err(MerkleError::Limit("record limit exceeded".into()));
        }
        if count == index {
            leaf = Some(leaf_hash(&line));
        }
        count += 1;
    }
    let leaf = leaf.ok_or_else(|| MerkleError::Invalid("proof index is out of range".into()))?;
    let mut siblings = Vec::new();
    let mut width = count;
    let mut cursor = index;
    let mut level = 0u32;
    while width > 1 {
        if cursor % 2 == 1 || cursor + 1 < width {
            reader.seek(SeekFrom::Start(0))?;
            let sibling_index = if cursor % 2 == 1 {
                cursor - 1
            } else {
                cursor + 1
            };
            let start = sibling_index
                .checked_mul(1u64 << level)
                .ok_or_else(|| MerkleError::Limit("proof index overflow".into()))?;
            let end = (start + (1u64 << level)).min(count);
            let mut subtree: Vec<Hash> = Vec::new();
            let mut position = 0u64;
            for line in reader.by_ref().split(b'\n') {
                let line = line?;
                if line.is_empty() && position == 0 {
                    continue;
                }
                if position >= start && position < end {
                    subtree.push(leaf_hash(&line));
                }
                position += 1;
            }
            while subtree.len() > 1 {
                let mut next = Vec::with_capacity(subtree.len().div_ceil(2));
                for pair in subtree.chunks(2) {
                    next.push(if pair.len() == 2 {
                        node_hash(&pair[0], &pair[1])
                    } else {
                        pair[0]
                    });
                }
                subtree = next;
            }
            siblings.push(hex::encode(*subtree.first().ok_or_else(|| {
                MerkleError::Invalid("empty sibling subtree".into())
            })?));
        }
        cursor /= 2;
        width = width.div_ceil(2);
        level += 1;
    }
    if siblings.len() > MAX_PROOF_DEPTH {
        return Err(MerkleError::Limit("proof depth limit exceeded".into()));
    }
    Ok(Proof {
        version: FORMAT_VERSION,
        leaf_count: count,
        index,
        leaf: hex::encode(leaf),
        siblings,
    })
}

pub fn build_proof_seek<R: BufRead + Seek>(
    reader: &mut R,
    index: u64,
    max_records: u64,
) -> Result<Proof, MerkleError> {
    reader.seek(SeekFrom::Start(0))?;
    let proof = build_proof(&mut *reader, index, max_records)?;
    reader.seek(SeekFrom::Start(0))?;
    Ok(proof)
}

fn decode_hash(s: &str) -> Result<Hash, MerkleError> {
    if s.len() != 64 {
        return Err(MerkleError::Invalid(
            "hash must contain exactly 32 bytes".into(),
        ));
    }
    let b = hex::decode(s).map_err(|_| MerkleError::Invalid("invalid hash encoding".into()))?;
    let mut h = [0; 32];
    h.copy_from_slice(&b);
    Ok(h)
}
pub fn verify(proof: &Proof, expected: &Root) -> Result<bool, MerkleError> {
    if proof.version != FORMAT_VERSION || expected.version != FORMAT_VERSION {
        return Err(MerkleError::Invalid(
            "unsupported tree format version".into(),
        ));
    }
    if proof.leaf_count == 0 || proof.index >= proof.leaf_count {
        return Err(MerkleError::Invalid("invalid proof index or count".into()));
    }
    let depth = if proof.leaf_count <= 1 {
        0
    } else {
        64 - (proof.leaf_count - 1).leading_zeros() as usize
    };
    if proof.siblings.len() > MAX_PROOF_DEPTH || proof.siblings.len() > depth {
        return Err(MerkleError::Limit("proof depth limit exceeded".into()));
    }
    let mut width = proof.leaf_count;
    let mut index = proof.index;
    let mut h = decode_hash(&proof.leaf)?;
    let mut sib = proof.siblings.iter();
    while width > 1 {
        let has_sibling = (index % 2 == 1) || index + 1 < width;
        if has_sibling {
            let s = decode_hash(
                sib.next()
                    .ok_or_else(|| MerkleError::Invalid("missing proof sibling".into()))?,
            )?;
            h = if index % 2 == 1 {
                node_hash(&s, &h)
            } else {
                node_hash(&h, &s)
            };
        }
        index /= 2;
        width = width.div_ceil(2);
    }
    if sib.next().is_some() {
        return Err(MerkleError::Invalid("extra proof siblings".into()));
    }
    Ok(hex::encode(h) == expected.root)
}

pub fn read_bounded<R: Read>(r: R) -> Result<Vec<u8>, MerkleError> {
    let mut bytes = Vec::new();
    r.take((MAX_ENCODED_PROOF_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ENCODED_PROOF_BYTES {
        return Err(MerkleError::Limit(
            "encoded proof exceeds size limit".into(),
        ));
    }
    Ok(bytes)
}
