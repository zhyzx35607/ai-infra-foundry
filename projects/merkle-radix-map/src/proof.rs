use std::collections::BTreeMap;

use crate::hash::{empty_root_hash, hash_node_encoding};
use crate::tree::{encode_node, Node};
use crate::{Error, Hash, Map, MAX_KEY_LEN, MAX_PROOF_BYTES, MAX_PROOF_NODES, MAX_VALUE_LEN};

const PROOF_MAGIC: &[u8; 4] = b"MRP1";
const NODE_MAGIC: &[u8; 4] = b"MRN1";

/// The result a proof is expected to establish for the supplied key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofClaim<'a> {
    Membership(&'a [u8]),
    NonMembership,
}

#[derive(Debug)]
struct DecodedNode {
    prefix: Vec<u8>,
    value: Option<Vec<u8>>,
    children: BTreeMap<u8, Hash>,
    hash: Hash,
}

impl Map {
    /// Builds a bounded proof for a key. The proof contains the canonical
    /// encodings of the nodes along the only path that can decide the claim.
    pub fn prove(&self, key: &[u8]) -> Result<Vec<u8>, Error> {
        if key.len() > MAX_KEY_LEN {
            return Err(Error::KeyTooLong);
        }

        let mut frames = Vec::new();
        let mut remaining = key;
        let mut current = self.root.as_deref();
        let mut total_len = PROOF_MAGIC.len() + 2;

        while let Some(node) = current {
            if frames.len() >= MAX_PROOF_NODES {
                return Err(Error::ProofTooLarge);
            }

            let encoded_len = encoded_node_len(node)?;
            let framed_len = 4usize
                .checked_add(encoded_len)
                .ok_or(Error::ProofTooLarge)?;
            total_len = total_len
                .checked_add(framed_len)
                .ok_or(Error::ProofTooLarge)?;
            if total_len > MAX_PROOF_BYTES {
                return Err(Error::ProofTooLarge);
            }

            let encoded = encode_node(node);
            if encoded.len() != encoded_len {
                return Err(Error::InvalidNodeEncoding(
                    "node encoder returned an unexpected length".into(),
                ));
            }
            frames.push(encoded);

            if !remaining.starts_with(&node.prefix) {
                break;
            }
            remaining = &remaining[node.prefix.len()..];
            if remaining.is_empty() {
                break;
            }

            let edge = remaining[0];
            remaining = &remaining[1..];
            current = node.children.get(&edge).map(|child| child.as_ref());
        }

        let frame_count = u16::try_from(frames.len()).map_err(|_| Error::ProofTooLarge)?;

        let mut proof = Vec::with_capacity(total_len);
        proof.extend_from_slice(PROOF_MAGIC);
        proof.extend_from_slice(&frame_count.to_be_bytes());
        for frame in frames {
            proof.extend_from_slice(&(frame.len() as u32).to_be_bytes());
            proof.extend_from_slice(&frame);
        }
        Ok(proof)
    }
}

/// Verifies a proof using only the trusted root, key, claim, and proof bytes.
/// The parser rejects noncanonical node encodings and any unconsumed material.
pub fn verify_proof(
    root: &Hash,
    key: &[u8],
    proof: &[u8],
    claim: ProofClaim<'_>,
) -> Result<(), Error> {
    if key.len() > MAX_KEY_LEN {
        return Err(Error::KeyTooLong);
    }
    if let ProofClaim::Membership(value) = claim {
        if value.len() > MAX_VALUE_LEN {
            return Err(Error::ValueTooLong);
        }
    }
    if proof.len() > MAX_PROOF_BYTES {
        return Err(Error::ProofTooLarge);
    }
    if proof.len() < PROOF_MAGIC.len() + 2 || &proof[..4] != PROOF_MAGIC {
        return Err(invalid_proof("bad proof header"));
    }

    let frame_count = u16::from_be_bytes([proof[4], proof[5]]) as usize;
    if frame_count > MAX_PROOF_NODES || frame_count > key.len() + 1 {
        return Err(invalid_proof("proof has too many nodes for this key"));
    }

    if frame_count == 0 {
        if proof.len() != PROOF_MAGIC.len() + 2 {
            return Err(invalid_proof("trailing proof material"));
        }
        if root != &empty_root_hash() {
            return Err(invalid_proof("empty proof does not match trusted root"));
        }
        return match claim {
            ProofClaim::NonMembership => Ok(()),
            ProofClaim::Membership(_) => Err(invalid_proof("membership claim for empty map")),
        };
    }

    let mut offset = PROOF_MAGIC.len() + 2;
    let mut nodes = Vec::with_capacity(frame_count);
    for _ in 0..frame_count {
        let length_end = offset
            .checked_add(4)
            .ok_or_else(|| invalid_proof("proof length overflow"))?;
        let length_bytes = proof
            .get(offset..length_end)
            .ok_or_else(|| invalid_proof("truncated node length"))?;
        let frame_len = u32::from_be_bytes(length_bytes.try_into().expect("fixed length")) as usize;
        offset = length_end;
        let frame_end = offset
            .checked_add(frame_len)
            .ok_or_else(|| invalid_proof("node length overflow"))?;
        let frame = proof
            .get(offset..frame_end)
            .ok_or_else(|| invalid_proof("truncated node frame"))?;
        nodes.push(decode_node(frame)?);
        offset = frame_end;
    }
    if offset != proof.len() {
        return Err(invalid_proof("trailing proof material"));
    }

    if nodes[0].hash != *root {
        return Err(invalid_proof("root node hash does not match trusted root"));
    }

    let mut key_offset = 0usize;
    let mut node_path_length = 0usize;
    let mut outcome = None;

    for index in 0..nodes.len() {
        let node = &nodes[index];
        let expanded_path_length = node_path_length
            .checked_add(node.prefix.len())
            .ok_or_else(|| invalid_proof("path length overflow"))?;
        if expanded_path_length > MAX_KEY_LEN {
            return Err(invalid_proof("node path exceeds the key length limit"));
        }

        let query_suffix = key
            .get(key_offset..)
            .ok_or_else(|| invalid_proof("query path offset is invalid"))?;
        if !query_suffix.starts_with(&node.prefix) {
            outcome = Some(None);
            if index + 1 != nodes.len() {
                return Err(invalid_proof("nodes follow a divergent path"));
            }
            break;
        }

        key_offset = key_offset
            .checked_add(node.prefix.len())
            .ok_or_else(|| invalid_proof("query path length overflow"))?;
        node_path_length = expanded_path_length;

        if key_offset == key.len() {
            outcome = Some(node.value.as_deref());
            if index + 1 != nodes.len() {
                return Err(invalid_proof("nodes follow a terminal key"));
            }
            break;
        }

        let edge = key[key_offset];
        let Some(expected_child_hash) = node.children.get(&edge) else {
            outcome = Some(None);
            if index + 1 != nodes.len() {
                return Err(invalid_proof("nodes follow a missing edge"));
            }
            break;
        };

        key_offset += 1;
        node_path_length = node_path_length
            .checked_add(1)
            .ok_or_else(|| invalid_proof("path length overflow"))?;
        let next = nodes
            .get(index + 1)
            .ok_or_else(|| invalid_proof("proof ends before the selected child"))?;
        if next.hash != *expected_child_hash {
            return Err(invalid_proof("child node hash does not match parent"));
        }
    }

    let actual_value = outcome.ok_or_else(|| invalid_proof("proof has no terminal node"))?;
    match (claim, actual_value) {
        (ProofClaim::Membership(expected), Some(actual)) if expected == actual => Ok(()),
        (ProofClaim::Membership(_), _) => {
            Err(invalid_proof("membership claim does not match proof"))
        }
        (ProofClaim::NonMembership, None) => Ok(()),
        (ProofClaim::NonMembership, Some(_)) => Err(invalid_proof("key is present")),
    }
}

fn decode_node(bytes: &[u8]) -> Result<DecodedNode, Error> {
    let mut cursor = Cursor::new(bytes);
    if cursor.take(4)? != NODE_MAGIC {
        return Err(invalid_proof("bad node header"));
    }

    let prefix_len = cursor.u16()? as usize;
    if prefix_len > MAX_KEY_LEN {
        return Err(invalid_proof("node prefix exceeds the key length limit"));
    }
    let prefix = cursor.take(prefix_len)?.to_vec();

    let value = match cursor.u8()? {
        0 => None,
        1 => {
            let value_len = cursor.u32()? as usize;
            if value_len > MAX_VALUE_LEN {
                return Err(invalid_proof("node value exceeds the value length limit"));
            }
            Some(cursor.take(value_len)?.to_vec())
        }
        _ => return Err(invalid_proof("invalid node value tag")),
    };

    let child_count = cursor.u16()? as usize;
    if child_count > 256 {
        return Err(invalid_proof("too many node children"));
    }
    let mut children = BTreeMap::new();
    let mut previous_label = None;
    for _ in 0..child_count {
        let label = cursor.u8()?;
        if previous_label.is_some_and(|previous| label <= previous) {
            return Err(invalid_proof("child labels are not strictly ordered"));
        }
        let hash: Hash = cursor.take(32)?.try_into().expect("fixed digest length");
        children.insert(label, hash);
        previous_label = Some(label);
    }
    if !cursor.is_finished() {
        return Err(invalid_proof("trailing bytes in node frame"));
    }
    if value.is_none() && children.len() <= 1 {
        return Err(invalid_proof("node violates radix path compression"));
    }

    Ok(DecodedNode {
        prefix,
        value,
        children,
        hash: hash_node_encoding(bytes),
    })
}

fn encoded_node_len(node: &Node) -> Result<usize, Error> {
    let prefix_len = u16::try_from(node.prefix.len()).map_err(|_| Error::ProofTooLarge)? as usize;
    let child_count =
        u16::try_from(node.children.len()).map_err(|_| Error::ProofTooLarge)? as usize;
    let value_len = match &node.value {
        Some(value) => {
            let _ = u32::try_from(value.len()).map_err(|_| Error::ProofTooLarge)?;
            1usize
                .checked_add(4)
                .and_then(|length| length.checked_add(value.len()))
                .ok_or(Error::ProofTooLarge)?
        }
        None => 1,
    };
    let children_len = child_count.checked_mul(33).ok_or(Error::ProofTooLarge)?;
    4usize
        .checked_add(2)
        .and_then(|length| length.checked_add(prefix_len))
        .and_then(|length| length.checked_add(value_len))
        .and_then(|length| length.checked_add(2))
        .and_then(|length| length.checked_add(children_len))
        .ok_or(Error::ProofTooLarge)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(|| invalid_proof("node length overflow"))?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| invalid_proof("truncated node frame"))?;
        self.offset = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_be_bytes(
            self.take(2)?.try_into().expect("fixed length"),
        ))
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(
            self.take(4)?.try_into().expect("fixed length"),
        ))
    }

    fn is_finished(&self) -> bool {
        self.offset == self.bytes.len()
    }
}

fn invalid_proof(message: &str) -> Error {
    Error::InvalidProof(message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{verify_proof, ProofClaim};
    use crate::{Error, Map, MAX_KEY_LEN, MAX_PROOF_BYTES, MAX_VALUE_LEN};

    fn sample_map() -> Map {
        Map::from_entries([
            (b"alpha".to_vec(), b"one".to_vec()),
            (b"beta".to_vec(), b"two".to_vec()),
            (b"gamma".to_vec(), b"three".to_vec()),
        ])
        .expect("sample entries are valid")
    }

    #[test]
    fn membership_and_nonmembership_claims_follow_the_committed_path() {
        let map = sample_map();
        let root = map.root_hash();
        let membership = map.prove(b"alpha").expect("proof generation succeeds");
        verify_proof(&root, b"alpha", &membership, ProofClaim::Membership(b"one"))
            .expect("membership proof verifies");

        let absence = map.prove(b"alpine").expect("proof generation succeeds");
        verify_proof(&root, b"alpine", &absence, ProofClaim::NonMembership)
            .expect("non-membership proof verifies");
        assert!(verify_proof(&root, b"alpha", &membership, ProofClaim::NonMembership).is_err());
        assert!(verify_proof(
            &root,
            b"alpha",
            &membership,
            ProofClaim::Membership(b"different")
        )
        .is_err());
    }

    #[test]
    fn malformed_hashes_lengths_trailing_bytes_and_budgets_are_rejected() {
        let map = sample_map();
        let root = map.root_hash();
        let proof = map.prove(b"alpha").expect("proof generation succeeds");

        // The first root child hash starts after the fixed node header and its
        // empty prefix, value tag, child count, and first child label.
        let mut changed_hash = proof.clone();
        changed_hash[20] ^= 1;
        assert!(verify_proof(
            &root,
            b"alpha",
            &changed_hash,
            ProofClaim::Membership(b"one")
        )
        .is_err());

        let mut truncated = proof.clone();
        truncated.pop();
        assert!(verify_proof(&root, b"alpha", &truncated, ProofClaim::Membership(b"one")).is_err());

        let mut trailing = proof;
        trailing.push(0);
        assert!(verify_proof(&root, b"alpha", &trailing, ProofClaim::Membership(b"one")).is_err());

        let oversized = vec![0; MAX_PROOF_BYTES + 1];
        assert_eq!(
            verify_proof(&root, b"alpha", &oversized, ProofClaim::Membership(b"one")),
            Err(Error::ProofTooLarge)
        );
    }

    #[test]
    fn empty_root_and_maximum_sized_entries_are_verifiable() {
        let empty = Map::new();
        let empty_proof = empty.prove(b"missing").expect("empty proof is bounded");
        verify_proof(
            &empty.root_hash(),
            b"missing",
            &empty_proof,
            ProofClaim::NonMembership,
        )
        .expect("empty root proves absence");

        let key = vec![b'k'; MAX_KEY_LEN];
        let value = vec![b'v'; MAX_VALUE_LEN];
        let map = empty.insert(&key, &value).expect("maximum entry is valid");
        let proof = map.prove(&key).expect("maximum entry proof is bounded");
        verify_proof(
            &map.root_hash(),
            &key,
            &proof,
            ProofClaim::Membership(&value),
        )
        .expect("maximum entry membership verifies");
        assert!(matches!(
            empty.insert(&vec![b'k'; MAX_KEY_LEN + 1], b"v"),
            Err(Error::KeyTooLong)
        ));
        assert!(matches!(
            empty.insert(b"k", &vec![b'v'; MAX_VALUE_LEN + 1]),
            Err(Error::ValueTooLong)
        ));
    }
}
