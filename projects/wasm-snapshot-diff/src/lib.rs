//! Runtime-neutral, bounded WebAssembly instance snapshots and page-aware restore plans.
//!
//! The crate never loads or executes a Wasm module. Callers provide a snapshot captured
//! at a safe point, and restore plans are validated data transformations only.

pub mod compat;
pub mod error;
pub mod patch;
pub mod schema;

pub use error::{Error, Result};
pub use schema::{Limits, Snapshot, FORMAT_VERSION, PAGE_SIZE};

/// Serialize a value as deterministic compact JSON. Snapshot structs use ordered
/// fields and sequences, making this suitable as the canonical JSON representation.
pub fn canonical_json<T: serde::Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|error| Error::Serialization(error.to_string()))
}
