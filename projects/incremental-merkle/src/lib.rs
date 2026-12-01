use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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
    pub parent: String,
    pub left_size: usize,
    pub right_size: usize,
    pub at_parent: bool,
    pub other: String,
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
    root: Option<Box<Node>>,
}

#[derive(Clone, Debug)]
struct Node {
    record: Record,
    priority: u64,
    size: usize,
    hash: DigestBytes,
    left: Option<Box<Node>>,
    right: Option<Box<Node>>,
}

impl Node {
    fn new(record: Record) -> Box<Self> {
        let priority = priority_for(record.key.as_bytes());
        let leaf = leaf_hash(&record);
        let empty = hash(&[2]);
        let hash = tree_hash_digests(&empty, leaf, &empty, 0, 0);
        Box::new(Self {
            record,
            priority,
            size: 1,
            hash,
            left: None,
            right: None,
        })
    }

    fn refresh(&mut self) {
        self.size = size(&self.left) + 1 + size(&self.right);
        self.hash = tree_hash(
            self.left.as_deref(),
            leaf_hash(&self.record),
            self.right.as_deref(),
            size(&self.left),
            size(&self.right),
        );
    }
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
        if find(&self.root, &key).is_some() {
            return Err(format!("duplicate key: {key}"));
        }
        let record = Record {
            key: key.clone(),
            value,
        };
        self.root = Some(insert_node(self.root.take(), Node::new(record), &key)?);
        Ok(())
    }

    pub fn replace(&mut self, key: &str, value: serde_json::Value) -> Result<(), String> {
        let Some(node) = find_mut(&mut self.root, key) else {
            return Err(format!("missing key: {key}"));
        };
        node.record.value = value;
        node.hash = leaf_hash(&node.record);
        refresh_path(&mut self.root, key);
        Ok(())
    }

    pub fn delete(&mut self, key: &str) -> Result<(), String> {
        if find(&self.root, key).is_none() {
            return Err(format!("missing key: {key}"));
        }
        self.root = delete_node(self.root.take(), key);
        Ok(())
    }

    pub fn root(&self) -> DigestBytes {
        self.root
            .as_deref()
            .map_or_else(|| hash(&[2]), |node| node.hash)
    }

    pub fn records(&self) -> Vec<Record> {
        let mut records = Vec::with_capacity(size(&self.root));
        collect(&self.root, &mut records);
        records
    }

    pub fn prove_range(&self, start: usize, end: usize) -> Result<RangeProof, String> {
        let total = size(&self.root);
        if start > end || end > total {
            return Err("range bounds out of order or outside index".into());
        }
        let records = self.records();
        let paths = (start..end)
            .map(|index| path_for(&self.root, index))
            .collect();
        Ok(RangeProof {
            total,
            start,
            records: records[start..end].to_vec(),
            paths,
        })
    }
}

fn size(node: &Option<Box<Node>>) -> usize {
    node.as_ref().map_or(0, |node| node.size)
}
fn priority_for(key: &[u8]) -> u64 {
    let digest = hash(key);
    u64::from_be_bytes(
        digest[..8]
            .try_into()
            .expect("digest prefix has fixed size"),
    )
}
fn find<'a>(root: &'a Option<Box<Node>>, key: &str) -> Option<&'a Node> {
    let mut current = root.as_deref();
    while let Some(node) = current {
        match key.cmp(&node.record.key) {
            std::cmp::Ordering::Equal => return Some(node),
            std::cmp::Ordering::Less => current = node.left.as_deref(),
            std::cmp::Ordering::Greater => current = node.right.as_deref(),
        }
    }
    None
}
fn find_mut<'a>(root: &'a mut Option<Box<Node>>, key: &str) -> Option<&'a mut Node> {
    let mut current = root.as_deref_mut();
    while let Some(node) = current {
        match key.cmp(&node.record.key) {
            std::cmp::Ordering::Equal => return Some(node),
            std::cmp::Ordering::Less => current = node.left.as_deref_mut(),
            std::cmp::Ordering::Greater => current = node.right.as_deref_mut(),
        }
    }
    None
}
fn insert_node(
    root: Option<Box<Node>>,
    new_node: Box<Node>,
    key: &str,
) -> Result<Box<Node>, String> {
    let Some(mut node) = root else {
        return Ok(new_node);
    };
    match key.cmp(&node.record.key) {
        std::cmp::Ordering::Equal => return Err(format!("duplicate key: {key}")),
        std::cmp::Ordering::Less => {
            node.left = Some(insert_node(node.left.take(), new_node, key)?);
            if node
                .left
                .as_ref()
                .is_some_and(|left| left.priority < node.priority)
            {
                node = rotate_right(node);
            }
        }
        std::cmp::Ordering::Greater => {
            node.right = Some(insert_node(node.right.take(), new_node, key)?);
            if node
                .right
                .as_ref()
                .is_some_and(|right| right.priority < node.priority)
            {
                node = rotate_left(node);
            }
        }
    }
    node.refresh();
    Ok(node)
}
fn delete_node(root: Option<Box<Node>>, key: &str) -> Option<Box<Node>> {
    let mut node = root?;
    match key.cmp(&node.record.key) {
        std::cmp::Ordering::Less => node.left = delete_node(node.left.take(), key),
        std::cmp::Ordering::Greater => node.right = delete_node(node.right.take(), key),
        std::cmp::Ordering::Equal => return merge(node.left.take(), node.right.take()),
    }
    node.refresh();
    Some(node)
}
fn merge(left: Option<Box<Node>>, right: Option<Box<Node>>) -> Option<Box<Node>> {
    match (left, right) {
        (None, tree) | (tree, None) => tree,
        (Some(mut left), Some(right)) if left.priority < right.priority => {
            left.right = merge(left.right.take(), Some(right));
            left.refresh();
            Some(left)
        }
        (Some(left), Some(mut right)) => {
            right.left = merge(Some(left), right.left.take());
            right.refresh();
            Some(right)
        }
    }
}
fn rotate_right(mut root: Box<Node>) -> Box<Node> {
    let mut pivot = root
        .left
        .take()
        .expect("right rotation requires left child");
    root.left = pivot.right.take();
    root.refresh();
    pivot.right = Some(root);
    pivot.refresh();
    pivot
}
fn rotate_left(mut root: Box<Node>) -> Box<Node> {
    let mut pivot = root
        .right
        .take()
        .expect("left rotation requires right child");
    root.right = pivot.left.take();
    root.refresh();
    pivot.left = Some(root);
    pivot.refresh();
    pivot
}
fn refresh_path(root: &mut Option<Box<Node>>, key: &str) {
    let Some(node) = root.as_deref_mut() else {
        return;
    };
    match key.cmp(&node.record.key) {
        std::cmp::Ordering::Less => refresh_path(&mut node.left, key),
        std::cmp::Ordering::Greater => refresh_path(&mut node.right, key),
        std::cmp::Ordering::Equal => {}
    }
    node.refresh();
}
fn collect(root: &Option<Box<Node>>, output: &mut Vec<Record>) {
    if let Some(node) = root {
        collect(&node.left, output);
        output.push(node.record.clone());
        collect(&node.right, output);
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
            let mut current = leaf_hash(record);
            let mut step_index = 0;
            let mut current_size = 1;
            let mut rank = 0usize;
            while step_index < path.len() {
                let step = &path[step_index];
                let sibling = match hex::decode(&step.sibling)
                    .ok()
                    .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
                {
                    Some(value) => value,
                    None => return false,
                };
                let parent = match hex::decode(&step.parent)
                    .ok()
                    .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
                {
                    Some(value) => value,
                    None => return false,
                };
                if step.at_parent {
                    if step.sibling_left || parent != current {
                        return false;
                    }
                    let other = match hex::decode(&step.other)
                        .ok()
                        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
                    {
                        Some(value) => value,
                        None => return false,
                    };
                    if current_size != 1 {
                        return false;
                    }
                    rank = step.left_size;
                    current = tree_hash_digests(
                        &sibling,
                        parent,
                        &other,
                        step.left_size,
                        step.right_size,
                    );
                } else if step.sibling_left {
                    if current_size != step.right_size {
                        return false;
                    }
                    rank = match step
                        .left_size
                        .checked_add(1)
                        .and_then(|offset| rank.checked_add(offset))
                    {
                        Some(value) => value,
                        None => return false,
                    };
                    current = tree_hash_digests(
                        &sibling,
                        parent,
                        &current,
                        step.left_size,
                        step.right_size,
                    );
                } else {
                    if current_size != step.left_size {
                        return false;
                    }
                    current = tree_hash_digests(
                        &current,
                        parent,
                        &sibling,
                        step.left_size,
                        step.right_size,
                    );
                }
                current_size = match step
                    .left_size
                    .checked_add(1)
                    .and_then(|n| n.checked_add(step.right_size))
                {
                    Some(value) => value,
                    None => return false,
                };
                step_index += 1;
            }
            current_size == proof.total && rank == index && &current == root
        })
}

fn path_for(root: &Option<Box<Node>>, index: usize) -> Vec<ProofStep> {
    let mut path = Vec::new();
    let mut node = root.as_deref();
    let mut rank = index;
    while let Some(current) = node {
        let left_size = current.left.as_ref().map_or(0, |child| child.size);
        if rank < left_size {
            let sibling = current
                .right
                .as_deref()
                .map_or_else(|| hash(&[2]), |child| child.hash);
            path.push(ProofStep {
                sibling: hex::encode(sibling),
                sibling_left: false,
                parent: hex::encode(leaf_hash(&current.record)),
                left_size,
                right_size: current.right.as_ref().map_or(0, |child| child.size),
                at_parent: false,
                other: String::new(),
            });
            node = current.left.as_deref();
        } else if rank > left_size {
            let sibling = current
                .left
                .as_deref()
                .map_or_else(|| hash(&[2]), |child| child.hash);
            path.push(ProofStep {
                sibling: hex::encode(sibling),
                sibling_left: true,
                parent: hex::encode(leaf_hash(&current.record)),
                left_size,
                right_size: current.right.as_ref().map_or(0, |child| child.size),
                at_parent: false,
                other: String::new(),
            });
            rank -= left_size + 1;
            node = current.right.as_deref();
        } else {
            let left = current
                .left
                .as_deref()
                .map_or_else(|| hash(&[2]), |child| child.hash);
            let right = current
                .right
                .as_deref()
                .map_or_else(|| hash(&[2]), |child| child.hash);
            path.push(ProofStep {
                sibling: hex::encode(left),
                sibling_left: false,
                parent: hex::encode(leaf_hash(&current.record)),
                left_size,
                right_size: current.right.as_ref().map_or(0, |child| child.size),
                at_parent: true,
                other: hex::encode(right),
            });
            break;
        }
    }
    path.reverse();
    path
}
fn tree_hash(
    left: Option<&Node>,
    own: DigestBytes,
    right: Option<&Node>,
    left_size: usize,
    right_size: usize,
) -> DigestBytes {
    let empty = hash(&[2]);
    let left_hash = left.map_or(&empty, |node| &node.hash);
    let right_hash = right.map_or(&empty, |node| &node.hash);
    tree_hash_digests(left_hash, own, right_hash, left_size, right_size)
}
fn tree_hash_digests(
    left: &DigestBytes,
    own: DigestBytes,
    right: &DigestBytes,
    left_size: usize,
    right_size: usize,
) -> DigestBytes {
    let mut bytes = Vec::with_capacity(113);
    bytes.push(3);
    bytes.extend_from_slice(&(left_size as u64).to_be_bytes());
    bytes.extend_from_slice(left);
    bytes.extend_from_slice(&own);
    bytes.extend_from_slice(&(right_size as u64).to_be_bytes());
    bytes.extend_from_slice(right);
    hash(&bytes)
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
fn hash(bytes: &[u8]) -> DigestBytes {
    Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(i: usize) -> Record {
        Record {
            key: format!("{i:03}"),
            value: serde_json::json!({"n": i}),
        }
    }

    #[test]
    fn mutations_keep_ordered_range_proofs_valid() {
        let mut index = MerkleIndex::from_records((0..17).map(record)).unwrap();
        for start in 0..17 {
            let proof = index.prove_range(start, (start + 3).min(17)).unwrap();
            assert!(verify_range(&index.root(), &proof));
            let mut changed = proof.clone();
            changed.records[0].value = serde_json::json!("tampered");
            assert!(!verify_range(&index.root(), &changed));
        }
        let original = index.root();
        index.replace("005", serde_json::json!({"n": 500})).unwrap();
        index.delete("006").unwrap();
        index
            .insert("017".into(), serde_json::json!({"n": 17}))
            .unwrap();
        let rebuilt = MerkleIndex::from_records(index.records()).unwrap();
        assert_eq!(index.root(), rebuilt.root());
        assert_ne!(original, index.root());
        let proof = index.prove_range(4, 10).unwrap();
        assert!(verify_range(&index.root(), &proof));
        let mut wrong_position = proof.clone();
        wrong_position.start += 1;
        assert!(!verify_range(&index.root(), &wrong_position));
        let mut wrong_path = proof.clone();
        wrong_path.paths[0][0].left_size += 1;
        assert!(!verify_range(&index.root(), &wrong_path));
        assert!(index.insert("005".into(), serde_json::json!(null)).is_err());
        assert_eq!(index.root(), rebuilt.root());
    }
}
