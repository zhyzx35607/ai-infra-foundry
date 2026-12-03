//! An immutable authenticated map over bounded byte keys and values.
//!
//! Each map version owns a root `Arc`. Mutations copy only the nodes along the
//! changed path, so existing roots remain valid snapshots.

mod hash;
pub mod proof;
pub mod storage;
mod tree;

pub use hash::Hash;
pub use proof::{verify_proof, ProofClaim};
pub use tree::{Error, Map, Node};

pub const MAX_KEY_LEN: usize = 4_096;
pub const MAX_VALUE_LEN: usize = 1_048_576;
pub const MAX_PROOF_BYTES: usize = 2_097_152;
pub const MAX_PROOF_NODES: usize = MAX_KEY_LEN + 1;
