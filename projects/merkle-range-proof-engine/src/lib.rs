use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::{BufRead, Read};

pub const FORMAT_VERSION: u8 = 1;
pub const DEFAULT_MAX_RECORDS: u64 = 10_000_000;
pub const DEFAULT_MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PROOF_NODES: usize = 256;
pub const MAX_PROOF_BYTES: usize = 1 << 20;
pub type Hash = [u8; 32];

const LEAF_DOMAIN: &[u8] = b"merkle-range-proof/v1/leaf\0";
const NODE_DOMAIN: &[u8] = b"merkle-range-proof/v1/node\0";
const EMPTY_DOMAIN: &[u8] = b"merkle-range-proof/v1/empty\0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Io(String),
    Invalid(String),
    Limit(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) | Self::Invalid(message) | Self::Limit(message) => {
                f.write_str(message)
            }
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Root {
    pub version: u8,
    pub leaf_count: u64,
    pub root: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InclusionProof {
    pub version: u8,
    pub leaf_count: u64,
    pub index: u64,
    pub record: String,
    /// Sibling hashes from the leaf level toward the root. Omitted when an odd
    /// node is promoted unchanged at that level.
    pub siblings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RangeNode {
    pub level: u32,
    pub index: u64,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RangeProof {
    pub version: u8,
    pub leaf_count: u64,
    pub start: u64,
    pub records: Vec<String>,
    /// Canonical maximal subtrees outside [start, start + records.len()).
    pub proof_nodes: Vec<RangeNode>,
}

fn leaf_hash(record: &[u8]) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(LEAF_DOMAIN);
    hasher.update((record.len() as u64).to_be_bytes());
    hasher.update(record);
    hasher.finalize().into()
}
fn node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(NODE_DOMAIN);
    hasher.update(left);
    hasher.update(right);
    hasher.finalize().into()
}
fn empty_hash() -> Hash {
    Sha256::digest(EMPTY_DOMAIN).into()
}
fn parent_width(width: u64) -> u64 {
    width / 2 + width % 2
}

/// A left-to-right binary Merkle tree. Each level pairs adjacent nodes, hashes
/// each pair, and promotes an unpaired final node unchanged. Empty input uses a
/// separately domain-separated digest. Records are raw bytes and their length
/// is committed as part of the leaf hash.
#[derive(Clone, Debug)]
pub struct Builder {
    levels: Vec<Vec<Hash>>,
    count: u64,
    max_records: u64,
    max_record_bytes: usize,
    input_bytes: u64,
    max_input_bytes: u64,
}
impl Builder {
    pub fn new(
        max_records: u64,
        max_record_bytes: usize,
        max_input_bytes: u64,
    ) -> Result<Self, Error> {
        if max_records == 0 || max_record_bytes == 0 || max_input_bytes == 0 {
            return Err(Error::Limit("all input limits must be positive".into()));
        }
        Ok(Self {
            levels: vec![Vec::new()],
            count: 0,
            max_records,
            max_record_bytes,
            input_bytes: 0,
            max_input_bytes,
        })
    }
    pub fn push(&mut self, record: &[u8]) -> Result<(), Error> {
        if self.count >= self.max_records {
            return Err(Error::Limit("record limit exceeded".into()));
        }
        let record_size =
            u64::try_from(record.len()).map_err(|_| Error::Limit("record size overflow".into()))?;
        self.input_bytes = self
            .input_bytes
            .checked_add(record_size)
            .ok_or_else(|| Error::Limit("input byte count overflow".into()))?;
        if self.input_bytes > self.max_input_bytes {
            return Err(Error::Limit("input byte limit exceeded".into()));
        }
        let leaves = &mut self.levels[0];
        leaves.push(leaf_hash(record));
        let mut level_index = 1;
        while self.levels[level_index - 1].len() > 1 {
            let previous = &self.levels[level_index - 1];
            let mut next = Vec::with_capacity(previous.len().div_ceil(2));
            for pair in previous.chunks(2) {
                next.push(if pair.len() == 2 {
                    node_hash(&pair[0], &pair[1])
                } else {
                    pair[0]
                });
            }
            if level_index < self.levels.len() {
                self.levels[level_index] = next;
            } else {
                self.levels.push(next);
            }
            level_index += 1;
        }
        self.levels.truncate(level_index);
        self.count += 1;
        Ok(())
    }
    pub fn count(&self) -> u64 {
        self.count
    }
    pub fn finish(&self) -> Root {
        let root = self
            .levels
            .iter()
            .rev()
            .find_map(|level| level.first())
            .copied()
            .unwrap_or_else(empty_hash);
        Root {
            version: FORMAT_VERSION,
            leaf_count: self.count,
            root: hex::encode(root),
        }
    }
    pub fn inclusion_proof(&self, index: u64, record: &[u8]) -> Result<InclusionProof, Error> {
        if index >= self.count {
            return Err(Error::Invalid("proof index is out of range".into()));
        }
        if record.len() > self.max_record_bytes {
            return Err(Error::Limit("record byte limit exceeded".into()));
        }
        let mut siblings = Vec::new();
        let mut cursor = index as usize;
        for level in self.levels.iter().take(self.levels.len().saturating_sub(1)) {
            if cursor % 2 == 1 {
                siblings.push(hex::encode(level[cursor - 1]));
            } else if cursor + 1 < level.len() {
                siblings.push(hex::encode(level[cursor + 1]));
            }
            cursor /= 2;
        }
        Ok(InclusionProof {
            version: FORMAT_VERSION,
            leaf_count: self.count,
            index,
            record: hex::encode(record),
            siblings,
        })
    }
    pub fn range_proof(&self, start: u64, end: u64) -> Result<RangeProof, Error> {
        if start >= end || end > self.count {
            return Err(Error::Invalid(
                "range must be non-empty and within the tree".into(),
            ));
        }
        let records = (start..end)
            .map(|index| hex::encode(self.levels[0][index as usize]))
            .collect();
        let mut proof_nodes = Vec::new();
        let mut width = self.count;
        let mut covered_start = start;
        let mut covered_end = end;
        for (level_index, level) in self
            .levels
            .iter()
            .enumerate()
            .take(self.levels.len().saturating_sub(1))
        {
            if covered_start % 2 == 1 {
                proof_nodes.push(RangeNode {
                    level: level_index as u32,
                    index: covered_start - 1,
                    hash: hex::encode(level[(covered_start - 1) as usize]),
                });
            }
            if covered_end % 2 == 1 && covered_end < width {
                proof_nodes.push(RangeNode {
                    level: level_index as u32,
                    index: covered_end,
                    hash: hex::encode(level[covered_end as usize]),
                });
            }
            covered_start /= 2;
            covered_end = parent_width(covered_end);
            width = parent_width(width);
        }
        if proof_nodes.len() > MAX_PROOF_NODES {
            return Err(Error::Limit("range proof node limit exceeded".into()));
        }
        Ok(RangeProof {
            version: FORMAT_VERSION,
            leaf_count: self.count,
            start,
            records,
            proof_nodes,
        })
    }
}

/// Reads newline-delimited records with bounded line and total byte sizes.
/// A final newline does not create an additional empty record. An empty file
/// has zero records, while interior blank lines are empty records.
pub fn build<R: BufRead>(
    mut reader: R,
    max_records: u64,
    max_record_bytes: usize,
    max_input_bytes: u64,
) -> Result<(Builder, Vec<Vec<u8>>), Error> {
    let mut builder = Builder::new(max_records, max_record_bytes, max_input_bytes)?;
    let mut records = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        let terminated = line.last() == Some(&b'\n');
        if terminated {
            line.pop();
        }
        if builder
            .input_bytes
            .checked_add(read as u64)
            .is_none_or(|bytes| bytes > max_input_bytes)
        {
            return Err(Error::Limit("input byte limit exceeded".into()));
        }
        if !terminated && line.is_empty() && records.is_empty() {
            break;
        }
        if line.len() > max_record_bytes {
            return Err(Error::Limit("record byte limit exceeded".into()));
        }
        builder.push(&line)?;
        records.push(line.clone());
    }
    Ok((builder, records))
}

fn decode_hash(value: &str) -> Result<Hash, Error> {
    let bytes = hex::decode(value).map_err(|_| Error::Invalid("invalid hash encoding".into()))?;
    if bytes.len() != 32 {
        return Err(Error::Invalid("hash must contain exactly 32 bytes".into()));
    }
    let mut hash = [0; 32];
    hash.copy_from_slice(&bytes);
    Ok(hash)
}
fn check_root(root: &Root) -> Result<Hash, Error> {
    if root.version != FORMAT_VERSION {
        return Err(Error::Invalid("unsupported root version".into()));
    }
    decode_hash(&root.root)
}
pub fn verify_inclusion(proof: &InclusionProof, expected: &Root) -> Result<bool, Error> {
    let expected_hash = check_root(expected)?;
    if proof.version != FORMAT_VERSION
        || proof.leaf_count != expected.leaf_count
        || proof.leaf_count == 0
        || proof.index >= proof.leaf_count
    {
        return Err(Error::Invalid("proof metadata does not match root".into()));
    }
    let mut hash = leaf_hash(
        &hex::decode(&proof.record)
            .map_err(|_| Error::Invalid("invalid record encoding".into()))?,
    );
    let mut width = proof.leaf_count;
    let mut index = proof.index;
    let mut siblings = proof.siblings.iter();
    while width > 1 {
        let has_sibling = index % 2 == 1 || index + 1 < width;
        if has_sibling {
            let sibling = decode_hash(
                siblings
                    .next()
                    .ok_or_else(|| Error::Invalid("missing inclusion sibling".into()))?,
            )?;
            hash = if index % 2 == 1 {
                node_hash(&sibling, &hash)
            } else {
                node_hash(&hash, &sibling)
            };
        }
        index /= 2;
        width = parent_width(width);
    }
    if siblings.next().is_some() {
        return Err(Error::Invalid("extra inclusion siblings".into()));
    }
    Ok(hash == expected_hash)
}

pub fn verify_range(proof: &RangeProof, expected: &Root) -> Result<bool, Error> {
    let expected_hash = check_root(expected)?;
    let end = proof
        .start
        .checked_add(proof.records.len() as u64)
        .ok_or_else(|| Error::Invalid("range boundary overflow".into()))?;
    if proof.version != FORMAT_VERSION
        || proof.leaf_count != expected.leaf_count
        || proof.records.is_empty()
        || proof.start >= end
        || end > proof.leaf_count
    {
        return Err(Error::Invalid("range metadata does not match root".into()));
    }
    if proof.proof_nodes.len() > MAX_PROOF_NODES {
        return Err(Error::Limit("range proof node limit exceeded".into()));
    }
    let mut known = std::collections::BTreeMap::<(u32, u64), Hash>::new();
    for (offset, record_hash) in proof.records.iter().enumerate() {
        known.insert((0, proof.start + offset as u64), decode_hash(record_hash)?);
    }
    let mut previous = None;
    for node in &proof.proof_nodes {
        let key = (node.level, node.index);
        if previous.is_some_and(|last| last >= key)
            || known.insert(key, decode_hash(&node.hash)?).is_some()
        {
            return Err(Error::Invalid(
                "range proof nodes are duplicate or out of order".into(),
            ));
        }
        previous = Some(key);
    }
    let mut width = proof.leaf_count;
    let mut level = 0u32;
    while width > 1 {
        let current: Vec<(u64, Hash)> = known
            .range((level, 0)..=(level, u64::MAX))
            .map(|((_, index), hash)| (*index, *hash))
            .collect();
        for (index, _) in current {
            let parent = index / 2;
            if known.contains_key(&(level + 1, parent)) {
                continue;
            }
            let left_index = parent * 2;
            let right_index = left_index + 1;
            let left = known.get(&(level, left_index)).copied();
            let right = if right_index < width {
                known.get(&(level, right_index)).copied()
            } else {
                None
            };
            if let (Some(left), Some(right)) = (left, right) {
                known.insert((level + 1, parent), node_hash(&left, &right));
            } else if let Some(left) = left {
                known.insert((level + 1, parent), left);
            }
        }
        width = parent_width(width);
        level += 1;
    }
    let Some(actual) = known.get(&(level, 0)) else {
        return Err(Error::Invalid("incomplete range proof".into()));
    };
    if known.keys().any(|(known_level, _)| *known_level > level) {
        return Err(Error::Invalid(
            "range proof contains an out-of-tree node".into(),
        ));
    }
    Ok(*actual == expected_hash)
}

pub fn read_bounded<R: Read>(reader: R) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_PROOF_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_PROOF_BYTES {
        return Err(Error::Limit("proof file exceeds byte limit".into()));
    }
    Ok(bytes)
}
