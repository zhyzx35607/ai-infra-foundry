//! Deterministic safe-point snapshots for a deliberately narrow Wasm state model.
//!
//! Supports one linear memory, numeric globals (i32/i64/f32/f64 bit patterns), and
//! table metadata plus nullable function indices. It does not serialize engine,
//! linker, stack, host resources, reference values, or execution/fuel state.
//! Callers must stop execution at a safe point and supply the same module fingerprint
//! and state shape when restoring.

use sha2::{Digest, Sha256};
use std::fmt;

const MAGIC: &[u8; 8] = b"WASMSNP1";
const VERSION: u16 = 1;
const HEADER_LEN: usize = 8 + 2 + 2 + 32 + 8 + 8 + 4 + 4 + 4 + 4;
const CHECKSUM_LEN: usize = 32;
const MAX_MEMORY: u64 = 64 * 1024 * 1024;
const MAX_GLOBALS: u32 = 4096;
const MAX_TABLE: u32 = 1_000_000;
const MAX_SNAPSHOT: usize = HEADER_LEN + MAX_MEMORY as usize + MAX_TABLE as usize * 5 + MAX_GLOBALS as usize * 9 + CHECKSUM_LEN;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ValueType { I32 = 1, I64 = 2, F32 = 3, F64 = 4 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Global { pub ty: ValueType, pub mutable: bool, pub bits: u64 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceState {
    pub module_fingerprint: [u8; 32],
    pub memory: Vec<u8>,
    pub memory_max_pages: u32,
    pub globals: Vec<Global>,
    /// Table entries are null or function indices. The table type is funcref only.
    pub table: Vec<Option<u32>>,
    pub table_max: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits { pub max_memory_bytes: u64, pub max_globals: u32, pub max_table_entries: u32, pub max_snapshot_bytes: usize }
impl Default for Limits {
    fn default() -> Self { Self { max_memory_bytes: MAX_MEMORY, max_globals: MAX_GLOBALS, max_table_entries: MAX_TABLE, max_snapshot_bytes: MAX_SNAPSHOT } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    Truncated, Oversized, BadMagic, UnsupportedVersion(u16), ChecksumMismatch,
    Invalid(&'static str), Incompatible(&'static str),
}
impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { match self {
        Self::Truncated => f.write_str("truncated snapshot"), Self::Oversized => f.write_str("snapshot exceeds configured bound"),
        Self::BadMagic => f.write_str("invalid snapshot magic"), Self::UnsupportedVersion(v) => write!(f, "unsupported snapshot version {v}"),
        Self::ChecksumMismatch => f.write_str("snapshot checksum mismatch"), Self::Invalid(s) => write!(f, "invalid snapshot: {s}"),
        Self::Incompatible(s) => write!(f, "incompatible instance: {s}"),
    }}
}
impl std::error::Error for SnapshotError {}
type Result<T> = std::result::Result<T, SnapshotError>;

fn validate_state(s: &InstanceState, l: Limits) -> Result<()> {
    if s.memory.len() as u64 > l.max_memory_bytes { return Err(SnapshotError::Oversized); }
    if !s.memory.len().is_multiple_of(65536) { return Err(SnapshotError::Invalid("memory length is not a Wasm page multiple")); }
    let pages = (s.memory.len() / 65536) as u64;
    if pages > u64::from(s.memory_max_pages) { return Err(SnapshotError::Invalid("memory exceeds declared maximum")); }
    if u64::from(s.memory_max_pages) > l.max_memory_bytes / 65536 { return Err(SnapshotError::Oversized); }
    if s.globals.len() > l.max_globals as usize { return Err(SnapshotError::Oversized); }
    for g in &s.globals {
        let valid = match g.ty { ValueType::I32 | ValueType::F32 => g.bits <= u32::MAX as u64, ValueType::I64 | ValueType::F64 => true };
        if !valid { return Err(SnapshotError::Invalid("32-bit global has out-of-range bits")); }
    }
    if s.table.len() > l.max_table_entries as usize || s.table_max > l.max_table_entries { return Err(SnapshotError::Oversized); }
    if s.table.len() > s.table_max as usize { return Err(SnapshotError::Invalid("table exceeds declared maximum")); }
    Ok(())
}

/// Encode a validated safe-point state in a length-bounded canonical binary format.
/// Header carries compatibility fingerprint, memory/table limits and global count.
pub fn capture(s: &InstanceState, limits: Limits) -> Result<Vec<u8>> {
    validate_state(s, limits)?;
    let mut payload = Vec::new();
    payload.extend_from_slice(&s.memory);
    for g in &s.globals { payload.push(g.ty as u8); payload.push(u8::from(g.mutable)); payload.extend_from_slice(&g.bits.to_le_bytes()); }
    for entry in &s.table { match entry { Some(i) => { payload.push(1); payload.extend_from_slice(&i.to_le_bytes()); }, None => { payload.push(0); payload.extend_from_slice(&0u32.to_le_bytes()); } } }
    let total = HEADER_LEN.checked_add(payload.len()).and_then(|v| v.checked_add(CHECKSUM_LEN)).ok_or(SnapshotError::Oversized)?;
    if total > limits.max_snapshot_bytes { return Err(SnapshotError::Oversized); }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(MAGIC); out.extend_from_slice(&VERSION.to_le_bytes()); out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&s.module_fingerprint); out.extend_from_slice(&(s.memory.len() as u64).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes()); out.extend_from_slice(&s.memory_max_pages.to_le_bytes());
    out.extend_from_slice(&(s.globals.len() as u32).to_le_bytes()); out.extend_from_slice(&s.table_max.to_le_bytes());
    out.extend_from_slice(&(s.table.len() as u32).to_le_bytes()); out.extend_from_slice(&payload);
    let digest = Sha256::digest(&out); out.extend_from_slice(&digest);
    Ok(out)
}

fn take<'a>(data: &'a [u8], cursor: &mut usize, n: usize) -> Result<&'a [u8]> {
    let end = cursor.checked_add(n).ok_or(SnapshotError::Invalid("length overflow"))?;
    let bytes = data.get(*cursor..end).ok_or(SnapshotError::Truncated)?; *cursor = end; Ok(bytes)
}
fn u32le(data: &[u8], cursor: &mut usize) -> Result<u32> { Ok(u32::from_le_bytes(take(data, cursor, 4)?.try_into().unwrap())) }
fn u64le(data: &[u8], cursor: &mut usize) -> Result<u64> { Ok(u64::from_le_bytes(take(data, cursor, 8)?.try_into().unwrap())) }

/// Fully validate and decode before returning replacement state. Callers can then
/// atomically swap it into a running instance without partial mutation.
pub fn restore(data: &[u8], expected_module: &[u8; 32], limits: Limits) -> Result<InstanceState> {
    if data.len() > limits.max_snapshot_bytes { return Err(SnapshotError::Oversized); }
    if data.len() < HEADER_LEN + CHECKSUM_LEN { return Err(SnapshotError::Truncated); }
    if &data[..8] != MAGIC { return Err(SnapshotError::BadMagic); }
    let mut c = 8;
    let version = u16::from_le_bytes(take(data, &mut c, 2)?.try_into().unwrap());
    if version != VERSION { return Err(SnapshotError::UnsupportedVersion(version)); }
    if u16::from_le_bytes(take(data, &mut c, 2)?.try_into().unwrap()) != 0 { return Err(SnapshotError::Invalid("reserved flags are nonzero")); }
    let fingerprint: [u8; 32] = take(data, &mut c, 32)?.try_into().unwrap();
    if &fingerprint != expected_module { return Err(SnapshotError::Incompatible("module fingerprint differs")); }
    let memory_len = usize::try_from(u64le(data, &mut c)?).map_err(|_| SnapshotError::Oversized)?;
    let payload_len = usize::try_from(u64le(data, &mut c)?).map_err(|_| SnapshotError::Oversized)?;
    let memory_max_pages = u32le(data, &mut c)?;
    let global_count = u32le(data, &mut c)?;
    let table_max = u32le(data, &mut c)?;
    let table_count = u32le(data, &mut c)?;
    if memory_len as u64 > limits.max_memory_bytes || global_count > limits.max_globals || table_count > limits.max_table_entries || table_max > limits.max_table_entries { return Err(SnapshotError::Oversized); }
    let expected_payload = memory_len.checked_add((global_count as usize).checked_mul(10).ok_or(SnapshotError::Oversized)?).and_then(|v| v.checked_add((table_count as usize).checked_mul(5)?)).ok_or(SnapshotError::Oversized)?;
    if payload_len != expected_payload { return Err(SnapshotError::Invalid("payload length does not match section counts")); }
    let expected_total = HEADER_LEN.checked_add(payload_len).and_then(|v| v.checked_add(CHECKSUM_LEN)).ok_or(SnapshotError::Oversized)?;
    if data.len() != expected_total { return if data.len() < expected_total { Err(SnapshotError::Truncated) } else { Err(SnapshotError::Invalid("trailing bytes")) }; }
    let checksum_at = data.len() - CHECKSUM_LEN;
    if Sha256::digest(&data[..checksum_at]).as_slice() != &data[checksum_at..] { return Err(SnapshotError::ChecksumMismatch); }
    let memory = take(data, &mut c, memory_len)?.to_vec();
    let mut globals = Vec::with_capacity(global_count as usize);
    for _ in 0..global_count {
        let ty = match take(data, &mut c, 1)?[0] { 1 => ValueType::I32, 2 => ValueType::I64, 3 => ValueType::F32, 4 => ValueType::F64, _ => return Err(SnapshotError::Invalid("unknown global type")) };
        let mutable = match take(data, &mut c, 1)?[0] { 0 => false, 1 => true, _ => return Err(SnapshotError::Invalid("invalid mutability flag")) };
        let bits = u64le(data, &mut c)?;
        if matches!(ty, ValueType::I32 | ValueType::F32) && bits > u32::MAX as u64 { return Err(SnapshotError::Invalid("32-bit global has out-of-range bits")); }
        globals.push(Global { ty, mutable, bits });
    }
    let mut table = Vec::with_capacity(table_count as usize);
    for _ in 0..table_count { let present = take(data, &mut c, 1)?[0]; let index = u32le(data, &mut c)?; match present { 0 if index == 0 => table.push(None), 1 => table.push(Some(index)), 0 => return Err(SnapshotError::Invalid("null table entry has nonzero index")), _ => return Err(SnapshotError::Invalid("invalid table entry tag")) } }
    let state = InstanceState { module_fingerprint: fingerprint, memory, memory_max_pages, globals, table, table_max };
    validate_state(&state, limits)?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> InstanceState { InstanceState { module_fingerprint: [7; 32], memory: vec![0x5a; 65536], memory_max_pages: 2, globals: vec![Global { ty: ValueType::I32, mutable: true, bits: 42 }, Global { ty: ValueType::F64, mutable: false, bits: 0x7ff8_0000_0000_0001 }], table: vec![Some(0), None, Some(9)], table_max: 4 } }
    #[test] fn round_trip_and_reject_bad_inputs() {
        let s = fixture(); let bytes = capture(&s, Limits::default()).unwrap();
        assert_eq!(restore(&bytes, &s.module_fingerprint, Limits::default()).unwrap(), s);
        assert_eq!(restore(&bytes[..bytes.len()-1], &s.module_fingerprint, Limits::default()), Err(SnapshotError::Truncated));
        assert_eq!(restore(&bytes, &[8; 32], Limits::default()), Err(SnapshotError::Incompatible("module fingerprint differs")));
        let mut bad = bytes.clone(); bad[0] ^= 1;
        assert_eq!(restore(&bad, &s.module_fingerprint, Limits::default()), Err(SnapshotError::BadMagic));
        let tiny = Limits { max_snapshot_bytes: bytes.len()-1, ..Limits::default() };
        assert_eq!(restore(&bytes, &s.module_fingerprint, tiny), Err(SnapshotError::Oversized));
    }
}
