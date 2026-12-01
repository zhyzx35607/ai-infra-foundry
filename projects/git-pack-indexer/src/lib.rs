//! Bounded, offline validation for Git packfiles and version 2 indexes.
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    io::{Cursor, Read},
    path::Path,
};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Limits {
    pub input_bytes: usize,
    pub objects: usize,
    pub object_bytes: usize,
    pub delta_depth: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: 512 * 1024 * 1024,
            objects: 2_000_000,
            object_bytes: 64 * 1024 * 1024,
            delta_depth: 64,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub offset: usize,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackSummary {
    pub version: u32,
    pub object_count: u32,
    pub bytes: usize,
    pub pack_checksum: String,
    pub entries: Vec<PackEntry>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackEntry {
    pub offset: usize,
    pub kind: String,
    pub declared_size: u64,
    pub compressed_bytes: usize,
    pub base_offset: Option<usize>,
    pub base_id: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexSummary {
    pub version: u32,
    pub object_count: usize,
    pub pack_checksum: String,
    pub index_checksum: String,
    pub ids_sorted: bool,
    pub entry_offsets: Vec<u64>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Error)]
pub enum InspectError {
    #[error("input exceeds configured byte limit")]
    InputLimit,
    #[error("invalid input at byte {offset}: {message}")]
    Invalid { offset: usize, message: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
fn invalid(offset: usize, message: impl Into<String>) -> InspectError {
    InspectError::Invalid {
        offset,
        message: message.into(),
    }
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn sha1(bytes: &[u8]) -> [u8; 20] {
    Sha1::digest(bytes).into()
}
fn check_size(bytes: &[u8], l: &Limits) -> Result<(), InspectError> {
    if bytes.len() > l.input_bytes {
        Err(InspectError::InputLimit)
    } else {
        Ok(())
    }
}

/// Parse framing and boundedly decompress each object to validate zlib boundaries and sizes.
pub fn inspect_pack(bytes: &[u8], limits: &Limits) -> Result<PackSummary, InspectError> {
    check_size(bytes, limits)?;
    if bytes.len() < 12 + 20 {
        return Err(invalid(0, "truncated pack header or trailer"));
    }
    if &bytes[..4] != b"PACK" {
        return Err(invalid(0, "bad pack signature"));
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 && version != 3 {
        return Err(invalid(4, format!("unsupported pack version {version}")));
    }
    let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    if count as usize > limits.objects {
        return Err(InspectError::InputLimit);
    }
    let body_end = bytes.len() - 20;
    let expected = sha1(&bytes[..body_end]);
    if bytes[body_end..] != expected {
        return Err(invalid(body_end, "pack checksum mismatch"));
    }
    let mut pos = 12usize;
    let mut entries = Vec::with_capacity((count as usize).min(100_000));
    for _ in 0..count {
        let start = pos;
        if pos >= body_end {
            return Err(invalid(pos, "missing object entry"));
        }
        let first = bytes[pos];
        pos += 1;
        let kind_code = (first >> 4) & 7;
        let mut size = (first & 15) as u64;
        let mut shift = 4u32;
        let mut byte = first;
        while byte & 0x80 != 0 {
            if pos >= body_end || shift >= 64 {
                return Err(invalid(pos, "truncated or overflowing object size"));
            }
            byte = bytes[pos];
            pos += 1;
            size |= ((byte & 0x7f) as u64)
                .checked_shl(shift)
                .ok_or_else(|| invalid(pos - 1, "object size overflow"))?;
            shift += 7;
        }
        if size > limits.object_bytes as u64 {
            return Err(InspectError::InputLimit);
        }
        let mut base_offset = None;
        let mut base_id = None;
        let kind = match kind_code {
            1 => "commit",
            2 => "tree",
            3 => "blob",
            4 => "tag",
            6 => {
                if pos >= body_end {
                    return Err(invalid(pos, "truncated ofs-delta base"));
                }
                let mut b = bytes[pos];
                pos += 1;
                let mut distance = (b & 0x7f) as usize;
                while b & 0x80 != 0 {
                    if pos >= body_end || distance > (usize::MAX >> 7) {
                        return Err(invalid(pos, "invalid ofs-delta distance"));
                    }
                    b = bytes[pos];
                    pos += 1;
                    distance = ((distance + 1) << 7) | (b & 0x7f) as usize;
                }
                if distance > start {
                    return Err(invalid(start, "ofs-delta base precedes pack data"));
                }
                base_offset = Some(start - distance);
                "ofs-delta"
            }
            7 => {
                if pos + 20 > body_end {
                    return Err(invalid(pos, "truncated ref-delta object id"));
                }
                base_id = Some(hex(&bytes[pos..pos + 20]));
                pos += 20;
                "ref-delta"
            }
            _ => return Err(invalid(start, format!("reserved object type {kind_code}"))),
        };
        let compressed_start = pos;
        let input = Cursor::new(&bytes[compressed_start..body_end]);
        let mut decoder = ZlibDecoder::new(input);
        let mut output = Vec::with_capacity((size as usize).min(64 * 1024));
        {
            let mut bounded = decoder
                .by_ref()
                .take(limits.object_bytes.saturating_add(1) as u64);
            bounded.read_to_end(&mut output)?;
        }
        let consumed = decoder.total_in() as usize;
        if output.len() > limits.object_bytes {
            return Err(InspectError::InputLimit);
        }
        if output.len() as u64 != size {
            return Err(invalid(
                start,
                format!(
                    "declared size {size} differs from decompressed size {}",
                    output.len()
                ),
            ));
        }
        if consumed == 0 {
            return Err(invalid(
                compressed_start,
                "invalid or truncated zlib stream",
            ));
        }
        pos = compressed_start
            .checked_add(consumed)
            .ok_or_else(|| invalid(compressed_start, "compressed length overflow"))?;
        if pos > body_end {
            return Err(invalid(
                compressed_start,
                "zlib stream crosses pack trailer",
            ));
        }
        entries.push(PackEntry {
            offset: start,
            kind: kind.into(),
            declared_size: size,
            compressed_bytes: consumed,
            base_offset,
            base_id,
        });
    }
    if pos != body_end {
        return Err(invalid(
            pos,
            format!("{} unclaimed bytes before pack trailer", body_end - pos),
        ));
    }
    Ok(PackSummary {
        version,
        object_count: count,
        bytes: bytes.len(),
        pack_checksum: hex(&expected),
        entries,
        diagnostics: vec![],
    })
}

fn read_bounded(path: &Path, limits: &Limits) -> Result<Vec<u8>, InspectError> {
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(limits.input_bytes.min(64 * 1024));
    file.take(limits.input_bytes.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    check_size(&bytes, limits)?;
    Ok(bytes)
}
pub fn inspect_pack_path(path: &Path, limits: &Limits) -> Result<PackSummary, InspectError> {
    inspect_pack(&read_bounded(path, limits)?, limits)
}

/// Validate a Git pack index v2. Large-offset table references and table ordering are checked.
pub fn inspect_index(bytes: &[u8], limits: &Limits) -> Result<IndexSummary, InspectError> {
    check_size(bytes, limits)?;
    if bytes.len() < 8 + 1024 + 40 {
        return Err(invalid(0, "truncated index"));
    }
    if bytes[..4] != [0xff, 0x74, 0x4f, 0x63] {
        return Err(invalid(0, "unsupported index signature (expected v2)"));
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 {
        return Err(invalid(4, "only index version 2 is supported"));
    }
    let fan = &bytes[8..8 + 1024];
    let count = u32::from_be_bytes(fan[1020..1024].try_into().unwrap()) as usize;
    if count > limits.objects {
        return Err(InspectError::InputLimit);
    }
    let ids_start: usize = 8 + 1024;
    let crc_start = ids_start
        .checked_add(count * 20)
        .ok_or_else(|| invalid(ids_start, "index length overflow"))?;
    let off_start = crc_start
        .checked_add(count * 4)
        .ok_or_else(|| invalid(crc_start, "index length overflow"))?;
    let large_count = bytes
        .len()
        .checked_sub(off_start + count * 4 + 40)
        .ok_or_else(|| invalid(bytes.len(), "truncated index tables"))?
        / 8;
    let expected_len = off_start + count * 4 + large_count * 8 + 40;
    if bytes.len() != expected_len {
        return Err(invalid(expected_len, "index table length mismatch"));
    }
    let mut cumulative = 0u32;
    for i in 0..256 {
        let n = u32::from_be_bytes(fan[i * 4..i * 4 + 4].try_into().unwrap());
        if n < cumulative {
            return Err(invalid(8 + i * 4, "fanout table decreases"));
        }
        cumulative = n;
    }
    if cumulative as usize != count {
        return Err(invalid(
            8 + 1020,
            "fanout count does not match object table",
        ));
    }
    let ids = &bytes[ids_start..crc_start];
    let sorted = ids.as_chunks::<20>().0.windows(2).all(|w| w[0] < w[1]);
    if !sorted {
        return Err(invalid(ids_start, "object IDs are not strictly sorted"));
    }
    let mut observed = [0u32; 256];
    for id in ids.as_chunks::<20>().0 {
        observed[id[0] as usize] += 1;
    }
    let mut total = 0u32;
    for (i, n) in observed.iter().enumerate() {
        total += *n;
        if u32::from_be_bytes(fan[i * 4..i * 4 + 4].try_into().unwrap()) != total {
            return Err(invalid(8 + i * 4, "fanout table disagrees with object IDs"));
        }
    }
    let offset_table = &bytes[off_start..off_start + count * 4];
    let large_start = off_start + count * 4;
    let mut referenced = 0usize;
    let mut entry_offsets = Vec::with_capacity(count.min(100_000));
    let mut seen = std::collections::BTreeSet::new();
    for (i, o) in offset_table.as_chunks::<4>().0.iter().enumerate() {
        let v = u32::from_be_bytes(*o);
        let offset = if v & 0x80000000 != 0 {
            let idx = (v & 0x7fffffff) as usize;
            if idx >= large_count {
                return Err(invalid(
                    off_start + i * 4,
                    "large offset index out of range",
                ));
            }
            referenced = referenced.max(idx + 1);
            u64::from_be_bytes(
                bytes[large_start + idx * 8..large_start + idx * 8 + 8]
                    .try_into()
                    .unwrap(),
            )
        } else {
            u64::from(v)
        };
        if offset < 12 || !seen.insert(offset) {
            return Err(invalid(
                off_start + i * 4,
                "pack offset is out of range or duplicated",
            ));
        }
        entry_offsets.push(offset);
    }
    if referenced != large_count {
        return Err(invalid(off_start, "unreferenced large-offset entry"));
    }
    let pack_pos = bytes.len() - 40;
    let pack_checksum = hex(&bytes[pack_pos..pack_pos + 20]);
    let index_checksum = sha1(&bytes[..bytes.len() - 20]);
    if bytes[bytes.len() - 20..] != index_checksum {
        return Err(invalid(bytes.len() - 20, "index checksum mismatch"));
    }
    Ok(IndexSummary {
        version,
        object_count: count,
        pack_checksum,
        index_checksum: hex(&index_checksum),
        ids_sorted: sorted,
        entry_offsets,
        diagnostics: vec![],
    })
}

pub fn inspect_index_path(path: &Path, limits: &Limits) -> Result<IndexSummary, InspectError> {
    inspect_index(&read_bounded(path, limits)?, limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_truncated_and_corrupt_pack() {
        assert!(inspect_pack(b"PACK", &Limits::default()).is_err());
        let mut p = b"PACK\0\0\0\x02\0\0\0\0".to_vec();
        let h = sha1(&p);
        p.extend_from_slice(&h);
        p[5] ^= 1;
        assert!(inspect_pack(&p, &Limits::default()).is_err());
    }
    #[test]
    fn rejects_bad_index_signature() {
        assert!(inspect_index(b"nope", &Limits::default()).is_err());
    }
}
