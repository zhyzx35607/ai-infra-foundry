use memmap2::Mmap;
use serde::Serialize;
use std::{
    fs::File,
    io::{self, Write},
    ops::Range,
    path::Path,
};

const MAGIC: &[u8; 8] = b"MMSEG001";
const VERSION: u32 = 1;
const HEADER_LEN: usize = 64;
const ENTRY_LEN: usize = 32;
pub const MAX_BLOCK_SIZE: usize = 16 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 4_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentError {
    Io(String),
    Corrupt(&'static str),
    Limit(&'static str),
    Invalid(&'static str),
}
impl std::fmt::Display for SegmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SegmentError {}
impl From<io::Error> for SegmentError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.to_string())
    }
}
type Result<T> = std::result::Result<T, SegmentError>;

#[derive(Debug, Clone, Copy)]
pub struct WriterConfig {
    pub block_size: usize,
}
impl Default for WriterConfig {
    fn default() -> Self {
        Self { block_size: 4096 }
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct Metadata {
    pub version: u32,
    pub entries: u64,
    pub block_size: u32,
    pub blocks: u32,
    pub file_bytes: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}
#[derive(Clone)]
struct IndexEntry {
    first: Vec<u8>,
    offset: usize,
    len: usize,
    crc: u32,
}
fn crc(bytes: &[u8]) -> u32 {
    crc32fast::hash(bytes)
}
fn put_u32(dst: &mut [u8], n: u32) {
    dst.copy_from_slice(&n.to_le_bytes());
}
fn put_u64(dst: &mut [u8], n: u64) {
    dst.copy_from_slice(&n.to_le_bytes());
}
fn u32at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Write sorted, unique records to an immutable segment file.
pub fn write_segment(
    path: impl AsRef<Path>,
    records: &[Record],
    config: WriterConfig,
) -> Result<Metadata> {
    if config.block_size == 0 || config.block_size > MAX_BLOCK_SIZE {
        return Err(SegmentError::Invalid("block size outside supported bounds"));
    }
    if records.len() > MAX_ENTRIES {
        return Err(SegmentError::Limit("entry count exceeds limit"));
    }
    for r in records {
        if r.key.is_empty() {
            return Err(SegmentError::Invalid("keys must be nonempty"));
        }
    }
    for pair in records.windows(2) {
        if pair[0].key >= pair[1].key {
            return Err(SegmentError::Invalid("keys must be strictly increasing"));
        }
    }
    let mut blocks: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut body = Vec::new();
    let mut first = Vec::new();
    for r in records {
        if r.key.len() > u32::MAX as usize || r.value.len() > u32::MAX as usize {
            return Err(SegmentError::Limit("record field too large"));
        }
        let size = 8usize
            .checked_add(r.key.len())
            .and_then(|x| x.checked_add(r.value.len()))
            .ok_or(SegmentError::Limit("record size overflow"))?;
        if size > config.block_size {
            return Err(SegmentError::Invalid(
                "record exceeds configured block size",
            ));
        }
        if !body.is_empty() && body.len() + size > config.block_size {
            blocks.push((std::mem::take(&mut first), std::mem::take(&mut body)));
        }
        if body.is_empty() {
            first = r.key.clone();
        }
        body.extend_from_slice(&(r.key.len() as u32).to_le_bytes());
        body.extend_from_slice(&(r.value.len() as u32).to_le_bytes());
        body.extend_from_slice(&r.key);
        body.extend_from_slice(&r.value);
    }
    if !body.is_empty() {
        blocks.push((first, body));
    }
    let data_start = HEADER_LEN
        .checked_add(
            blocks
                .len()
                .checked_mul(ENTRY_LEN)
                .ok_or(SegmentError::Limit("index overflow"))?,
        )
        .ok_or(SegmentError::Limit("index overflow"))?;
    let mut index = Vec::with_capacity(blocks.len() * ENTRY_LEN);
    let mut data = Vec::new();
    for (first, bytes) in &blocks {
        if first.len() > 8 {
            return Err(SegmentError::Invalid(
                "keys longer than 8 bytes are unsupported by v1 index",
            ));
        }
        let offset = data_start
            .checked_add(data.len())
            .ok_or(SegmentError::Limit("file size overflow"))?;
        index.extend_from_slice(&(first.len() as u32).to_le_bytes());
        index.extend_from_slice(&[0; 4]);
        let mut key = [0u8; 8];
        key[..first.len()].copy_from_slice(first);
        index.extend_from_slice(&key);
        index.extend_from_slice(&(offset as u64).to_le_bytes());
        index.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        index.extend_from_slice(&crc(bytes).to_le_bytes());
        data.extend_from_slice(bytes);
    }
    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(MAGIC);
    put_u32(&mut header[8..12], VERSION);
    put_u32(&mut header[12..16], config.block_size as u32);
    put_u64(&mut header[16..24], records.len() as u64);
    put_u32(&mut header[24..28], blocks.len() as u32);
    put_u32(&mut header[28..32], crc(&index));
    put_u64(&mut header[32..40], HEADER_LEN as u64);
    put_u64(&mut header[40..48], data_start as u64);
    let header_crc = crc(&header[..60]);
    put_u32(&mut header[60..64], header_crc);
    let mut file = File::create(path)?;
    file.write_all(&header)?;
    file.write_all(&index)?;
    file.write_all(&data)?;
    file.sync_all()?;
    Ok(Metadata {
        version: VERSION,
        entries: records.len() as u64,
        block_size: config.block_size as u32,
        blocks: blocks.len() as u32,
        file_bytes: (data_start + data.len()) as u64,
    })
}

pub struct Segment {
    map: Mmap,
    entries: u64,
    block_size: usize,
    index: Vec<IndexEntry>,
}
impl Segment {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_limits(path, MAX_ENTRIES, MAX_BLOCK_SIZE)
    }
    pub fn open_with_limits(
        path: impl AsRef<Path>,
        max_entries: usize,
        max_block_size: usize,
    ) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        if len < HEADER_LEN as u64 {
            return Err(SegmentError::Corrupt("truncated header"));
        }
        let map = unsafe { Mmap::map(&file)? };
        if &map[..8] != MAGIC {
            return Err(SegmentError::Corrupt("bad magic"));
        }
        if u32at(&map, 8) != VERSION {
            return Err(SegmentError::Corrupt("unsupported version"));
        }
        if crc(&map[..60]) != u32at(&map, 60) {
            return Err(SegmentError::Corrupt("header checksum mismatch"));
        }
        let block_size = u32at(&map, 12) as usize;
        let entries = u64at(&map, 16);
        let count = u32at(&map, 24) as usize;
        if block_size == 0 || block_size > max_block_size || block_size > MAX_BLOCK_SIZE {
            return Err(SegmentError::Limit("block size exceeds limit"));
        }
        if entries > max_entries as u64 || entries > MAX_ENTRIES as u64 || count > MAX_ENTRIES {
            return Err(SegmentError::Limit("segment count exceeds limit"));
        }
        let index_start = u64at(&map, 32);
        let data_start = u64at(&map, 40);
        let expected_data = index_start
            .checked_add(
                (count as u64)
                    .checked_mul(ENTRY_LEN as u64)
                    .ok_or(SegmentError::Corrupt("index size overflow"))?,
            )
            .ok_or(SegmentError::Corrupt("index size overflow"))?;
        if index_start != HEADER_LEN as u64 || data_start != expected_data || data_start > len {
            return Err(SegmentError::Corrupt("invalid index offsets"));
        }
        let index_bytes = &map[index_start as usize..data_start as usize];
        if crc(index_bytes) != u32at(&map, 28) {
            return Err(SegmentError::Corrupt("index checksum mismatch"));
        }
        let mut index = Vec::with_capacity(count);
        let mut prev: Option<Vec<u8>> = None;
        let mut next = data_start;
        for i in 0..count {
            let o = i * ENTRY_LEN;
            let n = u32at(index_bytes, o) as usize;
            if n == 0 || n > 8 {
                return Err(SegmentError::Corrupt("invalid indexed key length"));
            }
            let key = index_bytes[o + 8..o + 8 + n].to_vec();
            if prev.as_ref().is_some_and(|p| p >= &key) {
                return Err(SegmentError::Corrupt("unordered index keys"));
            }
            let offset = u64at(index_bytes, o + 16);
            let blen = u32at(index_bytes, o + 24) as usize;
            let expected_crc = u32at(index_bytes, o + 28);
            if offset != next
                || blen == 0
                || blen > block_size
                || offset.checked_add(blen as u64).is_none_or(|end| end > len)
            {
                return Err(SegmentError::Corrupt("invalid block bounds"));
            }
            let end = offset as usize + blen;
            if crc(&map[offset as usize..end]) != expected_crc {
                return Err(SegmentError::Corrupt("block checksum mismatch"));
            }
            index.push(IndexEntry {
                first: key.clone(),
                offset: offset as usize,
                len: blen,
                crc: expected_crc,
            });
            prev = Some(key);
            next = end as u64;
        }
        if next != len || (entries == 0) != index.is_empty() {
            return Err(SegmentError::Corrupt("entry or file length mismatch"));
        }
        let segment = Self {
            map,
            entries,
            block_size,
            index,
        };
        segment.validate_blocks()?;
        Ok(segment)
    }
    fn block_records(&self, idx: usize) -> Result<Vec<Record>> {
        let e = &self.index[idx];
        let bytes = &self.map[e.offset..e.offset + e.len];
        if crc(bytes) != e.crc {
            return Err(SegmentError::Corrupt("block checksum mismatch"));
        }
        let mut pos = 0;
        let mut result = Vec::new();
        while pos < bytes.len() {
            if bytes.len() - pos < 8 {
                return Err(SegmentError::Corrupt("truncated record header"));
            }
            let kl = u32at(bytes, pos) as usize;
            let vl = u32at(bytes, pos + 4) as usize;
            pos += 8;
            let end = pos
                .checked_add(kl)
                .and_then(|x| x.checked_add(vl))
                .ok_or(SegmentError::Corrupt("record length overflow"))?;
            if kl == 0 || end > bytes.len() {
                return Err(SegmentError::Corrupt("invalid record bounds"));
            }
            let key = bytes[pos..pos + kl].to_vec();
            let value = bytes[pos + kl..end].to_vec();
            pos = end;
            if result.last().is_some_and(|r: &Record| r.key >= key) {
                return Err(SegmentError::Corrupt("unordered block records"));
            }
            result.push(Record { key, value });
        }
        if result.first().map(|r| r.key.as_slice()) != Some(e.first.as_slice()) {
            return Err(SegmentError::Corrupt("index key does not match block"));
        }
        Ok(result)
    }
    fn validate_blocks(&self) -> Result<()> {
        let mut count = 0u64;
        let mut prev: Option<Vec<u8>> = None;
        for i in 0..self.index.len() {
            let records = self.block_records(i)?;
            for r in records {
                if prev.as_ref().is_some_and(|p| p >= &r.key) {
                    return Err(SegmentError::Corrupt("keys not globally ordered"));
                }
                prev = Some(r.key);
                count += 1;
            }
        }
        if count != self.entries {
            return Err(SegmentError::Corrupt("entry count mismatch"));
        }
        Ok(())
    }
    pub fn metadata(&self) -> Metadata {
        Metadata {
            version: VERSION,
            entries: self.entries,
            block_size: self.block_size as u32,
            blocks: self.index.len() as u32,
            file_bytes: self.map.len() as u64,
        }
    }
    fn candidate(&self, key: &[u8]) -> usize {
        self.index
            .partition_point(|e| e.first.as_slice() <= key)
            .saturating_sub(1)
    }
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if self.index.is_empty() {
            return Ok(None);
        }
        for r in self.block_records(self.candidate(key))? {
            if r.key == key {
                return Ok(Some(r.value));
            }
            if r.key.as_slice() > key {
                break;
            }
        }
        Ok(None)
    }
    pub fn range(&self, bounds: Range<Vec<u8>>, limit: usize) -> Result<Vec<Record>> {
        self.iter_range(&bounds, limit, false)
    }
    pub fn range_reverse(&self, bounds: Range<Vec<u8>>, limit: usize) -> Result<Vec<Record>> {
        self.iter_range(&bounds, limit, true)
    }
    fn iter_range(
        &self,
        bounds: &Range<Vec<u8>>,
        limit: usize,
        reverse: bool,
    ) -> Result<Vec<Record>> {
        if bounds.start > bounds.end {
            return Err(SegmentError::Invalid("range start exceeds end"));
        }
        let mut out = Vec::new();
        if limit == 0 || bounds.start == bounds.end {
            return Ok(out);
        }
        if reverse {
            for i in (0..self.index.len()).rev() {
                for r in self.block_records(i)?.into_iter().rev() {
                    if r.key.as_slice() >= bounds.end.as_slice() {
                        continue;
                    }
                    if r.key.as_slice() < bounds.start.as_slice() {
                        return Ok(out);
                    }
                    out.push(r);
                    if out.len() == limit {
                        return Ok(out);
                    }
                }
            }
        } else {
            let start = self.candidate(&bounds.start);
            for i in start..self.index.len() {
                for r in self.block_records(i)? {
                    if r.key.as_slice() < bounds.start.as_slice() {
                        continue;
                    }
                    if r.key.as_slice() >= bounds.end.as_slice() {
                        return Ok(out);
                    }
                    out.push(r);
                    if out.len() == limit {
                        return Ok(out);
                    }
                }
            }
        }
        Ok(out)
    }
}
