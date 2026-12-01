use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub type DigestBytes = [u8; 32];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Record {
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProofStep {
    pub sibling: String,
    pub sibling_left: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RangeProof {
    pub total: usize,
    pub start: usize,
    pub records: Vec<Record>,
    pub paths: Vec<Vec<ProofStep>>,
}

#[derive(Clone, Debug, Default)]
pub struct MerkleIndex {
    records: BTreeMap<String, serde_json::Value>,
}

impl MerkleIndex {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn from_records(records: impl IntoIterator<Item = Record>) -> Result<Self, String> {
        let mut index = Self::new();
        for record in records {
            index.insert(record.key, record.value)?;
        }
        Ok(index)
    }
    pub fn insert(&mut self, key: String, value: serde_json::Value) -> Result<(), String> {
        if self.records.contains_key(&key) {
            return Err(format!("duplicate key: {key}"));
        }
        self.records.insert(key, value);
        Ok(())
    }
    pub fn replace(&mut self, key: &str, value: serde_json::Value) -> Result<(), String> {
        let slot = self
            .records
            .get_mut(key)
            .ok_or_else(|| format!("missing key: {key}"))?;
        *slot = value;
        Ok(())
    }
    pub fn delete(&mut self, key: &str) -> Result<(), String> {
        self.records
            .remove(key)
            .map(|_| ())
            .ok_or_else(|| format!("missing key: {key}"))
    }
    pub fn root(&self) -> DigestBytes {
        root_for(&self.leaf_hashes())
    }
    pub fn records(&self) -> Vec<Record> {
        self.records
            .iter()
            .map(|(key, value)| Record {
                key: key.clone(),
                value: value.clone(),
            })
            .collect()
    }
    pub fn prove_range(&self, start: usize, end: usize) -> Result<RangeProof, String> {
        let all = self.records();
        if start > end || end > all.len() {
            return Err("range bounds out of order or outside index".into());
        }
        let hashes: Vec<_> = all.iter().map(leaf_hash).collect();
        let paths = (start..end).map(|index| path_for(&hashes, index)).collect();
        Ok(RangeProof {
            total: all.len(),
            start,
            records: all[start..end].to_vec(),
            paths,
        })
    }
    fn leaf_hashes(&self) -> Vec<DigestBytes> {
        self.records().iter().map(leaf_hash).collect()
    }
}

pub fn verify_range(root: &DigestBytes, proof: &RangeProof) -> bool {
    let Some(end) = proof.start.checked_add(proof.records.len()) else {
        return false;
    };
    if proof.records.len() != proof.paths.len() || end > proof.total {
        return false;
    }
    proof
        .records
        .iter()
        .zip(&proof.paths)
        .enumerate()
        .all(|(offset, (record, path))| {
            let index = proof.start + offset;
            let mut hash = leaf_hash(record);
            let mut position = index;
            let mut width = proof.total;
            let mut step_index = 0;
            while width > 1 {
                let Some(step) = path.get(step_index) else {
                    return false;
                };
                let sibling = match hex::decode(&step.sibling)
                    .ok()
                    .and_then(|b| <[u8; 32]>::try_from(b).ok())
                {
                    Some(v) => v,
                    None => return false,
                };
                let expected_left = position % 2 == 1;
                if step.sibling_left != expected_left {
                    return false;
                }
                hash = if expected_left {
                    node_hash(&sibling, &hash)
                } else {
                    node_hash(&hash, &sibling)
                };
                position /= 2;
                width = width.div_ceil(2);
                step_index += 1;
            }
            step_index == path.len() && &hash == root
        })
}

fn leaf_hash(record: &Record) -> DigestBytes {
    let key = record.key.as_bytes();
    let value = serde_json::to_vec(&record.value).expect("JSON value serialization is infallible");
    let mut bytes = Vec::with_capacity(1 + 8 + key.len() + 8 + value.len());
    bytes.push(0);
    bytes.extend_from_slice(&(key.len() as u64).to_be_bytes());
    bytes.extend_from_slice(key);
    bytes.extend_from_slice(&(value.len() as u64).to_be_bytes());
    bytes.extend_from_slice(&value);
    hash(&bytes)
}
fn node_hash(left: &DigestBytes, right: &DigestBytes) -> DigestBytes {
    let mut bytes = Vec::with_capacity(65);
    bytes.push(1);
    bytes.extend_from_slice(left);
    bytes.extend_from_slice(right);
    hash(&bytes)
}
fn hash(bytes: &[u8]) -> DigestBytes {
    Sha256::digest(bytes).into()
}
fn root_for(hashes: &[DigestBytes]) -> DigestBytes {
    if hashes.is_empty() {
        return hash(&[2]);
    }
    let mut level = hashes.to_vec();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|pair| node_hash(&pair[0], pair.get(1).unwrap_or(&pair[0])))
            .collect();
    }
    level[0]
}
fn path_for(hashes: &[DigestBytes], index: usize) -> Vec<ProofStep> {
    let mut level = hashes.to_vec();
    let mut position = index;
    let mut path = Vec::new();
    while level.len() > 1 {
        let sibling_index = if position % 2 == 1 {
            position - 1
        } else {
            (position + 1).min(level.len() - 1)
        };
        path.push(ProofStep {
            sibling: hex::encode(level[sibling_index]),
            sibling_left: position % 2 == 1,
        });
        level = level
            .chunks(2)
            .map(|pair| node_hash(&pair[0], pair.get(1).unwrap_or(&pair[0])))
            .collect();
        position /= 2;
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn updates_proofs_and_independent_rebuild() {
        let records = (0..17)
            .map(|i| Record {
                key: format!("{i:03}"),
                value: serde_json::json!({"n":i}),
            })
            .collect::<Vec<_>>();
        let mut index = MerkleIndex::from_records(records.clone()).unwrap();
        let proof = index.prove_range(4, 9).unwrap();
        let root = MerkleIndex::from_records(records.clone()).unwrap().root();
        assert!(verify_range(&root, &proof));
        let mut changed = proof.clone();
        changed.records[0].value = serde_json::json!("modified");
        assert!(!verify_range(&root, &changed));
        let mut bad_path = proof;
        bad_path.paths[0][0].sibling_left = !bad_path.paths[0][0].sibling_left;
        assert!(!verify_range(&root, &bad_path));
        index.replace("005", serde_json::json!({"n":500})).unwrap();
        index.delete("006").unwrap();
        let rebuilt = MerkleIndex::from_records(index.records()).unwrap();
        assert_eq!(index.root(), rebuilt.root());
        assert_ne!(root, index.root());
    }
}
