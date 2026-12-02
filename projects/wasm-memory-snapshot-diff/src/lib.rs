use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

pub const FORMAT_VERSION: u32 = 1;
pub const DEFAULT_PAGE_SIZE: u64 = 65_536;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SnapshotHeader {
    pub format_version: u32,
    pub memory_index: u32,
    pub declared_size: u64,
    pub page_size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    pub header: SnapshotHeader,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChangedRange {
    pub offset: u64,
    pub length: u64,
    pub zeroed_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PageSummary {
    pub page_index: u64,
    pub changed_bytes: u64,
    pub zeroed_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diff {
    pub memory_index: u32,
    pub before_size: u64,
    pub after_size: u64,
    pub page_size: u64,
    pub changed_bytes: u64,
    pub zeroed_bytes: u64,
    pub growth_bytes: u64,
    pub shrinkage_bytes: u64,
    pub changed_ranges: Vec<ChangedRange>,
    pub pages: Vec<PageSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_snapshot_bytes: u64,
    pub max_page_size: u64,
    pub block_size: usize,
    pub coalesce_gap: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_snapshot_bytes: 1024 * 1024 * 1024,
            max_page_size: 16 * 1024 * 1024,
            block_size: 64 * 1024,
            coalesce_gap: 0,
        }
    }
}

pub fn write_snapshot<W: Write>(
    writer: &mut W,
    memory_index: u32,
    page_size: u64,
    reader: &mut impl Read,
    limit: u64,
) -> io::Result<SnapshotHeader> {
    validate_page_size(page_size, u64::MAX)?;
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let next = (bytes.len() as u64)
            .checked_add(count as u64)
            .ok_or_else(|| invalid("snapshot size overflow"))?;
        if next > limit {
            return Err(invalid("snapshot exceeds configured byte limit"));
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    let header = header_for(memory_index, page_size, &bytes);
    let header_bytes = serde_json::to_vec(&header).map_err(invalid)?;
    writer.write_all(b"WMSD")?;
    writer.write_all(&(header_bytes.len() as u32).to_le_bytes())?;
    writer.write_all(&header_bytes)?;
    writer.write_all(&bytes)?;
    Ok(header)
}

pub fn read_snapshot<R: Read>(reader: &mut R, limits: &Limits) -> io::Result<Snapshot> {
    if limits.block_size == 0 {
        return Err(invalid("block size must be positive"));
    }
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    if &magic != b"WMSD" {
        return Err(invalid("invalid snapshot magic"));
    }
    let mut length = [0; 4];
    reader.read_exact(&mut length)?;
    let header_len = u32::from_le_bytes(length) as usize;
    if header_len == 0 || header_len > 64 * 1024 {
        return Err(invalid("invalid snapshot header length"));
    }
    let mut raw_header = vec![0; header_len];
    reader.read_exact(&mut raw_header)?;
    let header: SnapshotHeader = serde_json::from_slice(&raw_header).map_err(invalid)?;
    if header.format_version != FORMAT_VERSION {
        return Err(invalid("unsupported snapshot format version"));
    }
    validate_page_size(header.page_size, limits.max_page_size)?;
    if header.declared_size > limits.max_snapshot_bytes {
        return Err(invalid("snapshot exceeds configured byte limit"));
    }
    let size = usize::try_from(header.declared_size).map_err(invalid)?;
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    let mut extra = [0];
    if reader.read(&mut extra)? != 0 {
        return Err(invalid("trailing bytes after snapshot payload"));
    }
    let digest = digest(&bytes);
    if header.sha256 != digest {
        return Err(invalid("snapshot integrity check failed"));
    }
    Ok(Snapshot { header, bytes })
}

pub fn read_snapshot_header<R: Read>(
    reader: &mut R,
    limits: &Limits,
) -> io::Result<SnapshotHeader> {
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    if &magic != b"WMSD" {
        return Err(invalid("invalid snapshot magic"));
    }
    let mut length = [0; 4];
    reader.read_exact(&mut length)?;
    let header_len = u32::from_le_bytes(length) as usize;
    if header_len == 0 || header_len > 64 * 1024 {
        return Err(invalid("invalid snapshot header length"));
    }
    let mut raw_header = vec![0; header_len];
    reader.read_exact(&mut raw_header)?;
    let header: SnapshotHeader = serde_json::from_slice(&raw_header).map_err(invalid)?;
    if header.format_version != FORMAT_VERSION {
        return Err(invalid("unsupported snapshot format version"));
    }
    validate_page_size(header.page_size, limits.max_page_size)?;
    if header.declared_size > limits.max_snapshot_bytes {
        return Err(invalid("snapshot exceeds configured byte limit"));
    }
    Ok(header)
}

pub fn diff<R: Read, S: Read>(
    before: &SnapshotHeader,
    old: &mut R,
    after: &SnapshotHeader,
    new: &mut S,
    limits: &Limits,
) -> io::Result<Diff> {
    if before.format_version != FORMAT_VERSION || after.format_version != FORMAT_VERSION {
        return Err(invalid("unsupported snapshot format version"));
    }
    if before.memory_index != after.memory_index {
        return Err(invalid("memory index mismatch"));
    }
    if before.page_size != after.page_size {
        return Err(invalid("page size mismatch"));
    }
    validate_page_size(before.page_size, limits.max_page_size)?;
    if limits.block_size == 0 {
        return Err(invalid("block size must be positive"));
    }
    for header in [before, after] {
        if header.declared_size > limits.max_snapshot_bytes {
            return Err(invalid("snapshot exceeds configured byte limit"));
        }
    }
    let mut old_hash = Sha256::new();
    let mut new_hash = Sha256::new();
    let mut changed_ranges: Vec<ChangedRange> = Vec::new();
    let mut pages: Vec<PageSummary> = Vec::new();
    let mut changed_bytes = 0u64;
    let mut zeroed_bytes = 0u64;
    let mut offset = 0u64;
    let mut old_buf = vec![0; limits.block_size];
    let mut new_buf = vec![0; limits.block_size];
    let comparable = before.declared_size.min(after.declared_size);
    let mut run_start = None;
    let mut run_end = 0u64;
    let mut run_zeroed = 0u64;
    let mut last_changed_end = 0u64;
    while offset < comparable {
        let amount = ((comparable - offset) as usize).min(limits.block_size);
        old.read_exact(&mut old_buf[..amount])?;
        new.read_exact(&mut new_buf[..amount])?;
        old_hash.update(&old_buf[..amount]);
        new_hash.update(&new_buf[..amount]);
        for i in 0..amount {
            let absolute = offset + i as u64;
            let changed = old_buf[i] != new_buf[i];
            if changed {
                changed_bytes += 1;
                let zeroed = old_buf[i] != 0 && new_buf[i] == 0;
                if zeroed {
                    zeroed_bytes += 1;
                }
                if run_start.is_some()
                    && absolute.saturating_sub(last_changed_end) > limits.coalesce_gap
                {
                    let start = run_start.take().expect("run start");
                    changed_ranges.push(ChangedRange {
                        offset: start,
                        length: run_end - start,
                        zeroed_bytes: run_zeroed,
                    });
                    run_zeroed = 0;
                }
                if run_start.is_none() {
                    run_start = Some(absolute);
                }
                run_end = absolute + 1;
                run_zeroed += u64::from(zeroed);
                last_changed_end = absolute + 1;
                let page = absolute / before.page_size;
                if pages.last().map(|p| p.page_index) != Some(page) {
                    pages.push(PageSummary {
                        page_index: page,
                        changed_bytes: 0,
                        zeroed_bytes: 0,
                    });
                }
                let summary = pages.last_mut().expect("page summary created");
                summary.changed_bytes += 1;
                summary.zeroed_bytes += u64::from(zeroed);
            } else if run_start.is_some()
                && absolute.saturating_sub(last_changed_end)
                    >= limits.coalesce_gap.saturating_add(1)
            {
                let start = run_start.take().expect("run start");
                changed_ranges.push(ChangedRange {
                    offset: start,
                    length: run_end - start,
                    zeroed_bytes: run_zeroed,
                });
                run_zeroed = 0;
            }
        }
        offset += amount as u64;
    }
    // Consume and hash tails so both payloads are checked in full.
    hash_tail(
        old,
        before.declared_size - comparable,
        limits.block_size,
        &mut old_hash,
    )?;
    hash_tail(
        new,
        after.declared_size - comparable,
        limits.block_size,
        &mut new_hash,
    )?;
    if hex::encode(old_hash.finalize()) != before.sha256
        || hex::encode(new_hash.finalize()) != after.sha256
    {
        return Err(invalid("snapshot integrity check failed"));
    }
    if let Some(start) = run_start {
        changed_ranges.push(ChangedRange {
            offset: start,
            length: run_end - start,
            zeroed_bytes: run_zeroed,
        });
    }
    Ok(Diff {
        memory_index: before.memory_index,
        before_size: before.declared_size,
        after_size: after.declared_size,
        page_size: before.page_size,
        changed_bytes,
        zeroed_bytes,
        growth_bytes: after.declared_size.saturating_sub(before.declared_size),
        shrinkage_bytes: before.declared_size.saturating_sub(after.declared_size),
        changed_ranges,
        pages,
    })
}

fn hash_tail(
    reader: &mut impl Read,
    mut remaining: u64,
    block_size: usize,
    hash: &mut Sha256,
) -> io::Result<()> {
    let mut buffer = vec![0; block_size];
    while remaining > 0 {
        let amount = remaining.min(block_size as u64) as usize;
        reader.read_exact(&mut buffer[..amount])?;
        hash.update(&buffer[..amount]);
        remaining -= amount as u64;
    }
    Ok(())
}
fn header_for(memory_index: u32, page_size: u64, bytes: &[u8]) -> SnapshotHeader {
    SnapshotHeader {
        format_version: FORMAT_VERSION,
        memory_index,
        declared_size: bytes.len() as u64,
        page_size,
        sha256: digest(bytes),
    }
}
fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn validate_page_size(page_size: u64, maximum: u64) -> io::Result<()> {
    if page_size == 0 || page_size > maximum {
        return Err(invalid("page size is outside configured bounds"));
    }
    Ok(())
}
fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

pub fn canonical_json<T: Serialize>(value: &T) -> serde_json::Result<String> {
    serde_json::to_string(value)
}
