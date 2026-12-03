use sha2::{Digest as _, Sha256};

pub type Hash = [u8; 32];

const NODE_DOMAIN: &[u8] = b"merkle-radix-map/node/v1\0";
const EMPTY_DOMAIN: &[u8] = b"merkle-radix-map/empty/v1\0";

pub(crate) fn hash_node_encoding(encoded: &[u8]) -> Hash {
    hash_domain(NODE_DOMAIN, encoded)
}

pub(crate) fn empty_root_hash() -> Hash {
    hash_domain(EMPTY_DOMAIN, &[])
}

fn hash_domain(domain: &[u8], payload: &[u8]) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(payload);
    hasher.finalize().into()
}
