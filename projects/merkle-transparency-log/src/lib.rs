use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

pub type Hash = [u8; 32];
pub const DEFAULT_CAPACITY: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogError {
    Capacity,
    InvalidIndex,
    InvalidSize,
    InvalidHash,
}
impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for LogError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InclusionProof {
    pub version: u8,
    pub index: usize,
    pub size: usize,
    pub leaf: String,
    pub nodes: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConsistencyProof {
    pub version: u8,
    pub old_size: usize,
    pub new_size: usize,
    pub nodes: Vec<String>,
}

pub fn leaf_hash(data: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update([0]);
    h.update(data);
    h.finalize().into()
}
pub fn node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut h = Sha256::new();
    h.update([1]);
    h.update(left);
    h.update(right);
    h.finalize().into()
}
fn split(n: usize) -> usize {
    let mut k = 1usize;
    while k <= (n - 1) / 2 {
        k <<= 1;
    }
    k
}
fn root(leaves: &[Hash]) -> Hash {
    match leaves.len() {
        0 => Sha256::digest([]).into(),
        1 => leaves[0],
        n => {
            let k = split(n);
            node_hash(&root(&leaves[..k]), &root(&leaves[k..]))
        }
    }
}
fn audit(leaves: &[Hash], index: usize, out: &mut Vec<Hash>) {
    if leaves.len() <= 1 {
        return;
    }
    let k = split(leaves.len());
    if index < k {
        audit(&leaves[..k], index, out);
        out.push(root(&leaves[k..]));
    } else {
        audit(&leaves[k..], index - k, out);
        out.push(root(&leaves[..k]));
    }
}
fn subproof(m: usize, leaves: &[Hash], complete: bool, out: &mut Vec<Hash>) {
    let n = leaves.len();
    if m == n {
        if !complete {
            out.push(root(leaves));
        }
        return;
    }
    let k = split(n);
    if m <= k {
        subproof(m, &leaves[..k], complete, out);
        out.push(root(&leaves[k..]));
    } else {
        subproof(m - k, &leaves[k..], false, out);
        out.push(root(&leaves[..k]));
    }
}
fn parse_hash(s: &str) -> Result<Hash, LogError> {
    let b = hex::decode(s).map_err(|_| LogError::InvalidHash)?;
    b.try_into().map_err(|_| LogError::InvalidHash)
}
fn verify_audit(h: Hash, i: usize, n: usize, proof: &[Hash], pos: &mut usize) -> Option<Hash> {
    if n == 0 || i >= n {
        return None;
    }
    if n == 1 {
        return Some(h);
    }
    let k = split(n);
    let child = if i < k {
        verify_audit(h, i, k, proof, pos)?
    } else {
        verify_audit(h, i - k, n - k, proof, pos)?
    };
    let sibling = *proof.get(*pos)?;
    *pos += 1;
    Some(if i < k {
        node_hash(&child, &sibling)
    } else {
        node_hash(&sibling, &child)
    })
}
#[allow(dead_code)]
fn verify_sub(m: usize, n: usize, proof: &[Hash]) -> Option<Hash> {
    let (mut fn_, mut sn) = (m - 1, n - 1);
    let mut p = 0;
    while fn_ & 1 == 1 {
        fn_ >>= 1;
        sn >>= 1;
    }
    if p >= proof.len() {
        return None;
    }
    let mut fr = proof[p];
    let mut sr = fr;
    p += 1;
    while sn > 0 {
        if fn_ & 1 == 1 || fn_ == sn {
            if p >= proof.len() {
                return None;
            }
            fr = node_hash(&proof[p], &fr);
            sr = node_hash(&proof[p], &sr);
            p += 1;
            while fn_ != 0 && fn_ & 1 == 0 {
                fn_ >>= 1;
                sn >>= 1;
            }
        } else {
            if p >= proof.len() {
                return None;
            }
            sr = node_hash(&sr, &proof[p]);
            p += 1;
        }
        fn_ >>= 1;
        sn >>= 1;
    }
    if p == proof.len() {
        Some(fr)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct MerkleLog {
    leaves: Vec<Vec<u8>>,
    capacity: usize,
}
impl Default for MerkleLog {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}
impl MerkleLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            leaves: Vec::new(),
            capacity,
        }
    }
    pub fn append(&mut self, data: Vec<u8>) -> Result<usize, LogError> {
        if self.leaves.len() >= self.capacity {
            return Err(LogError::Capacity);
        }
        let i = self.leaves.len();
        self.leaves.push(data);
        Ok(i)
    }
    pub fn len(&self) -> usize {
        self.leaves.len()
    }
    pub fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }
    fn hashes(&self) -> Vec<Hash> {
        self.leaves.iter().map(|x| leaf_hash(x)).collect()
    }
    pub fn root(&self) -> Hash {
        root(&self.hashes())
    }
    pub fn root_at(&self, size: usize) -> Result<Hash, LogError> {
        if size > self.len() {
            return Err(LogError::InvalidSize);
        }
        Ok(root(&self.hashes()[..size]))
    }
    pub fn inclusion_proof(&self, index: usize, size: usize) -> Result<InclusionProof, LogError> {
        if size > self.len() {
            return Err(LogError::InvalidSize);
        }
        if index >= size {
            return Err(LogError::InvalidIndex);
        }
        let hs = self.hashes();
        let mut nodes = Vec::new();
        audit(&hs[..size], index, &mut nodes);
        Ok(InclusionProof {
            version: 1,
            index,
            size,
            leaf: hex::encode(&self.leaves[index]),
            nodes: nodes.iter().map(hex::encode).collect(),
        })
    }
    pub fn consistency_proof(
        &self,
        old_size: usize,
        new_size: usize,
    ) -> Result<ConsistencyProof, LogError> {
        if old_size > new_size || new_size > self.len() {
            return Err(LogError::InvalidSize);
        }
        let hs = self.hashes();
        let mut nodes = Vec::new();
        if old_size > 0 && old_size < new_size {
            subproof(old_size, &hs[..new_size], false, &mut nodes);
        }
        Ok(ConsistencyProof {
            version: 1,
            old_size,
            new_size,
            nodes: nodes.iter().map(hex::encode).collect(),
        })
    }
}
pub fn verify_inclusion(proof: &InclusionProof, expected: &str) -> bool {
    if proof.version != 1 {
        return false;
    }
    let Ok(leaf) = hex::decode(&proof.leaf) else {
        return false;
    };
    let Ok(nodes) = proof
        .nodes
        .iter()
        .map(|x| parse_hash(x))
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    let mut pos = 0;
    verify_audit(leaf_hash(&leaf), proof.index, proof.size, &nodes, &mut pos)
        .is_some_and(|h| pos == nodes.len() && hex::encode(h) == expected)
}
pub fn verify_consistency(p: &ConsistencyProof, old_root: &str, new_root: &str) -> bool {
    if p.version != 1 || p.old_size > p.new_size {
        return false;
    }
    let Ok(nodes) = p
        .nodes
        .iter()
        .map(|x| parse_hash(x))
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    if p.old_size == 0 {
        return nodes.is_empty() && old_root == hex::encode(Sha256::digest([]));
    }
    if p.old_size == p.new_size {
        return nodes.is_empty() && old_root == new_root;
    }
    let (mut fn_, mut sn) = (p.old_size - 1, p.new_size - 1);
    while fn_ & 1 == 1 {
        fn_ >>= 1;
        sn >>= 1;
    }
    let Some(first) = nodes.first().copied() else {
        return false;
    };
    let (mut fr, mut sr, mut pos) = (first, first, 1);
    while sn > 0 {
        if pos >= nodes.len() {
            return false;
        }
        let x = nodes[pos];
        if fn_ & 1 == 1 || fn_ == sn {
            fr = node_hash(&x, &fr);
            sr = node_hash(&x, &sr);
            pos += 1;
            while fn_ != 0 && fn_ & 1 == 0 {
                fn_ >>= 1;
                sn >>= 1;
            }
        } else {
            sr = node_hash(&sr, &x);
            pos += 1;
        }
        fn_ >>= 1;
        sn >>= 1;
    }
    pos == nodes.len() && hex::encode(fr) == old_root && hex::encode(sr) == new_root
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proofs_and_tampering() {
        for n in 1..40 {
            let mut l = MerkleLog::new(50);
            for i in 0..n {
                l.append(format!("item-{i}").into_bytes()).unwrap();
            }
            let r = hex::encode(l.root());
            for i in 0..n {
                let p = l.inclusion_proof(i, n).unwrap();
                assert!(verify_inclusion(&p, &r), "index {i} of {n}");
                let mut bad = p.clone();
                bad.leaf.push('x');
                assert!(!verify_inclusion(&bad, &r));
                let mut extra = p.clone();
                extra.nodes.push(hex::encode([0u8; 32]));
                assert!(!verify_inclusion(&extra, &r));
            }
            for m in 1..n {
                let p = l.consistency_proof(m, n).unwrap();
                assert!(
                    verify_consistency(&p, &hex::encode(l.root_at(m).unwrap()), &r),
                    "{m}->{n}"
                );
            }
        }
    }
    #[test]
    fn capacity_and_empty() {
        let mut l = MerkleLog::new(0);
        assert_eq!(l.append(vec![]), Err(LogError::Capacity));
        assert_eq!(l.root(), <[u8; 32]>::from(Sha256::digest([])));
    }
}
