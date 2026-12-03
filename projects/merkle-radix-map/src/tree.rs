use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use crate::hash::{empty_root_hash, hash_node_encoding};
use crate::{Hash, MAX_KEY_LEN, MAX_VALUE_LEN};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    KeyTooLong,
    ValueTooLong,
    ProofTooLarge,
    InvalidProof(String),
    InvalidNodeEncoding(String),
    InvalidArgument(String),
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeyTooLong => write!(f, "key exceeds {MAX_KEY_LEN} bytes"),
            Self::ValueTooLong => write!(f, "value exceeds {MAX_VALUE_LEN} bytes"),
            Self::ProofTooLarge => write!(f, "proof exceeds the configured byte budget"),
            Self::InvalidProof(message) => write!(f, "invalid proof: {message}"),
            Self::InvalidNodeEncoding(message) => write!(f, "invalid node encoding: {message}"),
            Self::InvalidArgument(message) => f.write_str(message),
            Self::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Debug)]
pub struct Node {
    pub(crate) prefix: Vec<u8>,
    pub(crate) value: Option<Vec<u8>>,
    pub(crate) children: BTreeMap<u8, Arc<Node>>,
    pub(crate) hash: Hash,
    pub(crate) size: usize,
    height: usize,
}

impl Node {
    fn create(
        prefix: Vec<u8>,
        value: Option<Vec<u8>>,
        children: BTreeMap<u8, Arc<Node>>,
    ) -> Result<Arc<Self>, Error> {
        if value.is_none() && children.len() <= 1 {
            return Err(Error::InvalidNodeEncoding(
                "empty or unary valueless node is not canonical".into(),
            ));
        }

        let mut size = usize::from(value.is_some());
        let mut child_height = 0usize;
        for child in children.values() {
            size = size
                .checked_add(child.size)
                .ok_or_else(|| Error::InvalidNodeEncoding("entry count overflow".into()))?;
            child_height = child_height.max(
                child
                    .height
                    .checked_add(1)
                    .ok_or_else(|| Error::InvalidNodeEncoding("path length overflow".into()))?,
            );
        }
        let height = prefix
            .len()
            .checked_add(child_height)
            .ok_or_else(|| Error::InvalidNodeEncoding("path length overflow".into()))?;
        if height > MAX_KEY_LEN {
            return Err(Error::KeyTooLong);
        }

        let mut node = Self {
            prefix,
            value,
            children,
            hash: [0; 32],
            size,
            height,
        };
        node.hash = hash_node_encoding(&encode_node(&node));
        Ok(Arc::new(node))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Map {
    pub(crate) root: Option<Arc<Node>>,
    len: usize,
}

impl Map {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_entries(
        entries: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>,
    ) -> Result<Self, Error> {
        let mut map = Self::new();
        for (key, value) in entries {
            map = map.insert(&key, &value)?;
        }
        Ok(map)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn root_hash(&self) -> Hash {
        self.root
            .as_ref()
            .map_or_else(empty_root_hash, |root| root.hash)
    }

    pub fn get(&self, key: &[u8]) -> Result<Option<&[u8]>, Error> {
        check_key(key)?;
        let mut node = self.root.as_deref();
        let mut offset = 0;
        while let Some(current) = node {
            let remaining = &key[offset..];
            if !remaining.starts_with(&current.prefix) {
                return Ok(None);
            }
            offset += current.prefix.len();
            if offset == key.len() {
                return Ok(current.value.as_deref());
            }
            let edge = key[offset];
            offset += 1;
            node = current.children.get(&edge).map(Arc::as_ref);
        }
        Ok(None)
    }

    /// Returns a new root while preserving this map as an immutable snapshot.
    pub fn insert(&self, key: &[u8], value: &[u8]) -> Result<Self, Error> {
        check_key(key)?;
        check_value(value)?;
        let inserted = self.get(key)?.is_none();
        let root = Some(insert_at(self.root.clone(), key, value)?);
        let len = if inserted {
            self.len
                .checked_add(1)
                .ok_or_else(|| Error::InvalidArgument("entry count overflow".into()))?
        } else {
            self.len
        };
        Ok(Self { root, len })
    }

    /// Returns a new root. Removing an absent key leaves the root unchanged.
    pub fn remove(&self, key: &[u8]) -> Result<Self, Error> {
        check_key(key)?;
        if self.get(key)?.is_none() {
            return Ok(self.clone());
        }
        let root = remove_at(
            self.root.as_ref().expect("present key has a root").clone(),
            key,
        )?;
        Ok(Self {
            root,
            len: self.len - 1,
        })
    }

    /// Returns entries in bytewise key order.
    pub fn entries(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut entries = Vec::new();
        let mut path = Vec::new();
        if let Some(root) = &self.root {
            collect_entries(root, &mut path, &mut entries);
        }
        entries
    }

    /// Returns each distinct reachable node hash once.
    pub fn node_hashes(&self) -> Vec<Hash> {
        let mut hashes = Vec::new();
        let mut seen = HashSet::new();
        if let Some(root) = &self.root {
            collect_node_hashes(root, &mut seen, &mut hashes);
        }
        hashes
    }

    pub fn node_count(&self) -> usize {
        self.node_hashes().len()
    }

    /// Returns all entries whose byte keys begin with `prefix`, in key order.
    pub fn iter_prefix(&self, prefix: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Error> {
        check_key(prefix)?;
        let mut results = Vec::new();
        let mut node = self.root.as_deref();
        let mut offset = 0usize;
        let mut path = Vec::new();
        while let Some(current) = node {
            let remaining = &prefix[offset..];
            let common = common_prefix_len(remaining, &current.prefix);
            if common < remaining.len().min(current.prefix.len()) {
                return Ok(results);
            }
            if remaining.len() <= current.prefix.len() {
                collect_entries(current, &mut path, &mut results);
                return Ok(results);
            }
            if common != current.prefix.len() {
                return Ok(results);
            }
            path.extend_from_slice(&current.prefix);
            offset += current.prefix.len();
            let edge = prefix[offset];
            path.push(edge);
            offset += 1;
            node = current.children.get(&edge).map(Arc::as_ref);
            if node.is_none() {
                return Ok(results);
            }
        }
        Ok(results)
    }

    pub(crate) fn node_records(&self) -> Vec<(Hash, Vec<u8>)> {
        let mut records = Vec::new();
        let mut seen = HashSet::new();
        if let Some(root) = &self.root {
            collect_node_records(root, &mut seen, &mut records);
        }
        records
    }

    pub(crate) fn from_node_records(
        root: Hash,
        records: &HashMap<Hash, Vec<u8>>,
    ) -> Result<Self, Error> {
        if root == empty_root_hash() {
            if !records.is_empty() {
                return Err(Error::InvalidNodeEncoding(
                    "empty root was supplied with node records".into(),
                ));
            }
            return Ok(Self::new());
        }
        if records.is_empty() {
            return Err(Error::InvalidNodeEncoding("root node is missing".into()));
        }

        let mut decoded = HashMap::with_capacity(records.len());
        for (expected_hash, encoded) in records {
            if hash_node_encoding(encoded) != *expected_hash {
                return Err(Error::InvalidNodeEncoding(
                    "content does not match its address".into(),
                ));
            }
            decoded.insert(*expected_hash, decode_node(encoded)?);
        }

        let mut active = HashSet::new();
        let mut built = HashMap::with_capacity(records.len());
        let root_node = build_node(root, &decoded, &mut active, &mut built)?;
        if built.len() != decoded.len() {
            return Err(Error::InvalidNodeEncoding(
                "node directory contains unreachable records".into(),
            ));
        }
        Ok(Self {
            len: root_node.size,
            root: Some(root_node),
        })
    }
}

fn check_key(key: &[u8]) -> Result<(), Error> {
    if key.len() > MAX_KEY_LEN {
        Err(Error::KeyTooLong)
    } else {
        Ok(())
    }
}

fn check_value(value: &[u8]) -> Result<(), Error> {
    if value.len() > MAX_VALUE_LEN {
        Err(Error::ValueTooLong)
    } else {
        Ok(())
    }
}

fn common_prefix_len(left: &[u8], right: &[u8]) -> usize {
    left.iter().zip(right).take_while(|(a, b)| a == b).count()
}

fn insert_at(node: Option<Arc<Node>>, key: &[u8], value: &[u8]) -> Result<Arc<Node>, Error> {
    let Some(node) = node else {
        return Node::create(key.to_vec(), Some(value.to_vec()), BTreeMap::new());
    };

    let shared = common_prefix_len(key, &node.prefix);
    if shared < node.prefix.len() {
        let old_edge = node.prefix[shared];
        let old_child = Node::create(
            node.prefix[shared + 1..].to_vec(),
            node.value.clone(),
            node.children.clone(),
        )?;
        let mut children = BTreeMap::new();
        children.insert(old_edge, old_child);

        let parent_value;
        if shared == key.len() {
            parent_value = Some(value.to_vec());
        } else {
            let new_edge = key[shared];
            let new_child = Node::create(
                key[shared + 1..].to_vec(),
                Some(value.to_vec()),
                BTreeMap::new(),
            )?;
            children.insert(new_edge, new_child);
            parent_value = None;
        }
        return Node::create(key[..shared].to_vec(), parent_value, children);
    }

    let remaining = &key[shared..];
    let mut children = node.children.clone();
    let value = if remaining.is_empty() {
        Some(value.to_vec())
    } else {
        let edge = remaining[0];
        let child = insert_at(children.remove(&edge), &remaining[1..], value)?;
        children.insert(edge, child);
        node.value.clone()
    };
    Node::create(node.prefix.clone(), value, children)
}

fn remove_at(node: Arc<Node>, key: &[u8]) -> Result<Option<Arc<Node>>, Error> {
    if !key.starts_with(&node.prefix) {
        return Ok(Some(node));
    }
    let remaining = &key[node.prefix.len()..];
    let mut value = node.value.clone();
    let mut children = node.children.clone();
    if remaining.is_empty() {
        value = None;
    } else {
        let edge = remaining[0];
        if let Some(child) = children.remove(&edge) {
            if let Some(replacement) = remove_at(child, &remaining[1..])? {
                children.insert(edge, replacement);
            }
        }
    }
    normalize(node.prefix.clone(), value, children)
}

fn normalize(
    prefix: Vec<u8>,
    value: Option<Vec<u8>>,
    children: BTreeMap<u8, Arc<Node>>,
) -> Result<Option<Arc<Node>>, Error> {
    if value.is_none() && children.is_empty() {
        return Ok(None);
    }
    if value.is_none() && children.len() == 1 {
        let (edge, child) = children.into_iter().next().expect("one child");
        let mut merged_prefix = prefix;
        merged_prefix.push(edge);
        merged_prefix.extend_from_slice(&child.prefix);
        return Node::create(merged_prefix, child.value.clone(), child.children.clone()).map(Some);
    }
    Node::create(prefix, value, children).map(Some)
}

fn collect_entries(node: &Node, path: &mut Vec<u8>, output: &mut Vec<(Vec<u8>, Vec<u8>)>) {
    let previous_len = path.len();
    path.extend_from_slice(&node.prefix);
    if let Some(value) = &node.value {
        output.push((path.clone(), value.clone()));
    }
    for (edge, child) in &node.children {
        path.push(*edge);
        collect_entries(child, path, output);
        path.pop();
    }
    path.truncate(previous_len);
}

fn collect_node_records(node: &Node, seen: &mut HashSet<Hash>, output: &mut Vec<(Hash, Vec<u8>)>) {
    if !seen.insert(node.hash) {
        return;
    }
    output.push((node.hash, encode_node(node)));
    for child in node.children.values() {
        collect_node_records(child, seen, output);
    }
}

fn collect_node_hashes(node: &Node, seen: &mut HashSet<Hash>, output: &mut Vec<Hash>) {
    if !seen.insert(node.hash) {
        return;
    }
    output.push(node.hash);
    for child in node.children.values() {
        collect_node_hashes(child, seen, output);
    }
}

pub(crate) fn encode_node(node: &Node) -> Vec<u8> {
    let mut encoded =
        Vec::with_capacity(9 + node.prefix.len() + node.value.as_ref().map_or(0, Vec::len));
    encoded.extend_from_slice(b"MRN1");
    encoded.extend_from_slice(&(node.prefix.len() as u16).to_be_bytes());
    encoded.extend_from_slice(&node.prefix);
    match &node.value {
        Some(value) => {
            encoded.push(1);
            encoded.extend_from_slice(&(value.len() as u32).to_be_bytes());
            encoded.extend_from_slice(value);
        }
        None => encoded.push(0),
    }
    encoded.extend_from_slice(&(node.children.len() as u16).to_be_bytes());
    for (edge, child) in &node.children {
        encoded.push(*edge);
        encoded.extend_from_slice(&child.hash);
    }
    encoded
}

#[derive(Clone)]
struct DecodedNode {
    prefix: Vec<u8>,
    value: Option<Vec<u8>>,
    children: Vec<(u8, Hash)>,
}

fn decode_node(encoded: &[u8]) -> Result<DecodedNode, Error> {
    let mut reader = Reader::new(encoded);
    if reader.take(4)? != b"MRN1" {
        return Err(Error::InvalidNodeEncoding("unknown node version".into()));
    }
    let prefix_len = usize::from(reader.u16()?);
    if prefix_len > MAX_KEY_LEN {
        return Err(Error::InvalidNodeEncoding(
            "prefix exceeds key limit".into(),
        ));
    }
    let prefix = reader.take(prefix_len)?.to_vec();
    let value = match reader.u8()? {
        0 => None,
        1 => {
            let length = usize::try_from(reader.u32()?)
                .map_err(|_| Error::InvalidNodeEncoding("value length overflow".into()))?;
            if length > MAX_VALUE_LEN {
                return Err(Error::InvalidNodeEncoding(
                    "value exceeds length limit".into(),
                ));
            }
            Some(reader.take(length)?.to_vec())
        }
        _ => return Err(Error::InvalidNodeEncoding("invalid value tag".into())),
    };
    let child_count = usize::from(reader.u16()?);
    let mut children = Vec::with_capacity(child_count);
    let mut previous_edge = None;
    for _ in 0..child_count {
        let edge = reader.u8()?;
        if previous_edge.is_some_and(|previous| edge <= previous) {
            return Err(Error::InvalidNodeEncoding(
                "child labels are not strictly increasing".into(),
            ));
        }
        let child_hash = reader.array32()?;
        children.push((edge, child_hash));
        previous_edge = Some(edge);
    }
    if !reader.is_empty() {
        return Err(Error::InvalidNodeEncoding("trailing node bytes".into()));
    }
    if value.is_none() && child_count <= 1 {
        return Err(Error::InvalidNodeEncoding(
            "empty or unary valueless node is not canonical".into(),
        ));
    }
    Ok(DecodedNode {
        prefix,
        value,
        children,
    })
}

fn build_node(
    hash: Hash,
    decoded: &HashMap<Hash, DecodedNode>,
    active: &mut HashSet<Hash>,
    built: &mut HashMap<Hash, Arc<Node>>,
) -> Result<Arc<Node>, Error> {
    if let Some(node) = built.get(&hash) {
        return Ok(node.clone());
    }
    if !active.insert(hash) {
        return Err(Error::InvalidNodeEncoding(
            "node graph contains a cycle".into(),
        ));
    }
    let node = decoded
        .get(&hash)
        .ok_or_else(|| Error::InvalidNodeEncoding("referenced child is missing".into()))?;
    let mut children = BTreeMap::new();
    for (edge, child_hash) in &node.children {
        let child = build_node(*child_hash, decoded, active, built)?;
        children.insert(*edge, child);
    }
    let result = Node::create(node.prefix.clone(), node.value.clone(), children)?;
    if result.hash != hash {
        return Err(Error::InvalidNodeEncoding(
            "decoded node hash does not match its address".into(),
        ));
    }
    active.remove(&hash);
    built.insert(hash, result.clone());
    Ok(result)
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(|| Error::InvalidNodeEncoding("length overflow".into()))?;
        let result = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| Error::InvalidNodeEncoding("truncated node".into()))?;
        self.offset = end;
        Ok(result)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_be_bytes(
            self.take(2)?.try_into().expect("two bytes"),
        ))
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(
            self.take(4)?.try_into().expect("four bytes"),
        ))
    }

    fn array32(&mut self) -> Result<Hash, Error> {
        Ok(self.take(32)?.try_into().expect("32 bytes"))
    }

    fn is_empty(&self) -> bool {
        self.offset == self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_on_write_delete_compression_and_prefix_iteration() {
        let first = Map::new()
            .insert(b"catalog/item-a", b"alpha")
            .unwrap()
            .insert(b"catalog/item-ab", b"beta")
            .unwrap()
            .insert(b"catalog", b"root")
            .unwrap();
        let historical_root = first.root_hash();
        let second = first.remove(b"catalog/item-a").unwrap();
        assert_eq!(first.get(b"catalog/item-a").unwrap(), Some(&b"alpha"[..]));
        assert_eq!(second.get(b"catalog/item-a").unwrap(), None);
        assert_eq!(first.root_hash(), historical_root);
        assert_eq!(
            second.iter_prefix(b"catalog/item").unwrap(),
            vec![(b"catalog/item-ab".to_vec(), b"beta".to_vec())]
        );
        assert_eq!(second.len(), 2);
    }

    #[test]
    fn roots_are_independent_of_insertion_order_and_round_trip_nodes() {
        let entries = vec![
            (b"a".to_vec(), b"one".to_vec()),
            (b"ab".to_vec(), b"two".to_vec()),
            (b"z".to_vec(), b"three".to_vec()),
            (Vec::new(), b"empty-key".to_vec()),
        ];
        let forward = Map::from_entries(entries.clone()).unwrap();
        let reverse = Map::from_entries(entries.into_iter().rev()).unwrap();
        assert_eq!(forward.root_hash(), reverse.root_hash());
        let records: HashMap<_, _> = forward.node_records().into_iter().collect();
        let loaded = Map::from_node_records(forward.root_hash(), &records).unwrap();
        assert_eq!(forward.entries(), loaded.entries());
    }
}
