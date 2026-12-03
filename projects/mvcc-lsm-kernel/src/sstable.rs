//! Immutable, checksummed sorted runs used by the storage engine.
//!
//! The on-disk file contains records in key-ascending / sequence-descending
//! order, followed by a compact index containing the offset of each key's
//! newest record. A checksum covers the header, records, and index.

use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"MVLSMR01";
const VERSION: u32 = 1;
const HEADER_LEN: usize = 8 + 4 + 8 + 8;
const CHECKSUM_LEN: usize = 4;
const MAX_RUN_BYTES: u64 = 1 << 30;
pub const MAX_KEY_BYTES: usize = 16 << 20;
pub const MAX_VALUE_BYTES: usize = 64 << 20;

/// A version of a key. `None` represents a tombstone; `Some(Vec::new())` is
/// an ordinary empty value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub sequence: u64,
    pub key: Vec<u8>,
    pub value: Option<Vec<u8>>,
}

/// An immutable run loaded into memory, with its validated on-disk key index.
#[derive(Clone, Debug)]
pub struct Run {
    records: Vec<Record>,
    index: Vec<(Vec<u8>, usize)>,
    encoded_len: u64,
}

impl Run {
    /// Sort and write a new run at `path`. The caller remains responsible for
    /// syncing the file and its parent directory before publishing its name.
    pub fn create(path: impl AsRef<Path>, records: &[Record]) -> io::Result<Self> {
        let mut records = records.to_vec();
        records.sort_by(record_order);
        validate_records(&records)?;
        let encoded = encode(&records)?;
        let mut file = File::create(path)?;
        file.write_all(&encoded)?;
        Ok(Self::from_sorted(records, encoded.len() as u64))
    }

    /// Read and fully validate a run, including record ordering, index offsets,
    /// format version, bounds, and checksum.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let metadata = fs::metadata(path.as_ref())?;
        let len = metadata.len();
        if len > MAX_RUN_BYTES {
            return Err(invalid_data("sorted run exceeds the supported size"));
        }
        let minimum = (HEADER_LEN + CHECKSUM_LEN) as u64;
        if len < minimum {
            return Err(invalid_data("sorted run is shorter than its header"));
        }

        let bytes = fs::read(path)?;
        if bytes.len() as u64 != len {
            return Err(invalid_data("sorted run changed while being read"));
        }
        let checksum_offset = bytes.len() - CHECKSUM_LEN;
        let stored_checksum = u32::from_le_bytes(
            bytes[checksum_offset..]
                .try_into()
                .expect("checksum slice has fixed length"),
        );
        if crc32(&bytes[..checksum_offset]) != stored_checksum {
            return Err(invalid_data("sorted run checksum mismatch"));
        }

        let mut cursor = 0;
        if take(&bytes, &mut cursor, MAGIC.len())? != MAGIC {
            return Err(invalid_data("invalid sorted-run magic"));
        }
        let version = take_u32(&bytes, &mut cursor)?;
        if version != VERSION {
            return Err(invalid_data("unsupported sorted-run version"));
        }
        let record_count = take_u64(&bytes, &mut cursor)?;
        let index_count = take_u64(&bytes, &mut cursor)?;
        let minimum_record_bytes = 13_u64;
        let minimum_index_bytes = 12_u64;
        let content_bytes = (checksum_offset - HEADER_LEN) as u64;
        if record_count > u64::from(u32::MAX)
            || index_count > record_count
            || record_count > content_bytes / minimum_record_bytes
            || index_count > content_bytes / minimum_index_bytes
        {
            return Err(invalid_data("invalid sorted-run record or index count"));
        }

        let mut records = Vec::with_capacity(record_count as usize);
        let mut record_offsets = Vec::with_capacity(record_count as usize);
        for _ in 0..record_count {
            record_offsets.push(cursor as u64);
            let sequence = take_u64_before(&bytes, &mut cursor, checksum_offset)?;
            let key_len = take_u32_before(&bytes, &mut cursor, checksum_offset)? as usize;
            if key_len > MAX_KEY_BYTES {
                return Err(invalid_data("sorted-run key exceeds the supported size"));
            }
            let value_tag = take_before(&bytes, &mut cursor, checksum_offset, 1)?[0];
            let key = take_before(&bytes, &mut cursor, checksum_offset, key_len)?.to_vec();
            let value = match value_tag {
                0 => None,
                1 => {
                    let value_len = take_u32_before(&bytes, &mut cursor, checksum_offset)? as usize;
                    if value_len > MAX_VALUE_BYTES {
                        return Err(invalid_data("sorted-run value exceeds the supported size"));
                    }
                    Some(take_before(&bytes, &mut cursor, checksum_offset, value_len)?.to_vec())
                }
                _ => return Err(invalid_data("invalid sorted-run value tag")),
            };
            records.push(Record {
                sequence,
                key,
                value,
            });
        }
        validate_records(&records)?;

        let mut index = Vec::with_capacity(index_count as usize);
        for _ in 0..index_count {
            let key_len = take_u32_before(&bytes, &mut cursor, checksum_offset)? as usize;
            if key_len > MAX_KEY_BYTES {
                return Err(invalid_data(
                    "sorted-run index key exceeds the supported size",
                ));
            }
            let key = take_before(&bytes, &mut cursor, checksum_offset, key_len)?.to_vec();
            let offset = take_u64_before(&bytes, &mut cursor, checksum_offset)?;
            let record_index = usize::try_from(offset)
                .ok()
                .and_then(|offset| record_offsets.binary_search(&(offset as u64)).ok())
                .ok_or_else(|| invalid_data("sorted-run index points outside a record"))?;
            if records[record_index].key != key {
                return Err(invalid_data(
                    "sorted-run index key does not match its record",
                ));
            }
            if index
                .last()
                .is_some_and(|(previous, _): &(Vec<u8>, usize)| previous >= &key)
            {
                return Err(invalid_data(
                    "sorted-run index keys are not strictly ordered",
                ));
            }
            index.push((key, record_index));
        }
        if cursor != checksum_offset {
            return Err(invalid_data("unexpected bytes after sorted-run index"));
        }

        let expected_index = make_index(&records);
        if index != expected_index {
            return Err(invalid_data(
                "sorted-run index is incomplete or inconsistent",
            ));
        }
        Ok(Self {
            records,
            index,
            encoded_len: len,
        })
    }

    /// Return the newest record for a key in this run.
    pub fn get(&self, key: &[u8]) -> Option<Record> {
        self.get_at(key, u64::MAX)
    }

    /// Return the newest version no later than `sequence` for a key.
    pub fn get_at(&self, key: &[u8], sequence: u64) -> Option<Record> {
        let first = self
            .index
            .binary_search_by(|(candidate, _)| candidate.as_slice().cmp(key))
            .ok()
            .map(|index| self.index[index].1)?;
        self.records[first..]
            .iter()
            .take_while(|record| record.key.as_slice() == key)
            .find(|record| record.sequence <= sequence)
            .cloned()
    }

    /// All records in key-ascending / sequence-descending order.
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// Number of bytes written for this run, including its header and index.
    pub fn encoded_len(&self) -> u64 {
        self.encoded_len
    }

    fn from_sorted(records: Vec<Record>, encoded_len: u64) -> Self {
        let index = make_index(&records);
        Self {
            records,
            index,
            encoded_len,
        }
    }
}

fn record_order(left: &Record, right: &Record) -> Ordering {
    left.key
        .cmp(&right.key)
        .then_with(|| right.sequence.cmp(&left.sequence))
}

fn validate_records(records: &[Record]) -> io::Result<()> {
    for record in records {
        if record.key.len() > MAX_KEY_BYTES {
            return Err(invalid_data("sorted-run key exceeds the supported size"));
        }
        if record
            .value
            .as_ref()
            .is_some_and(|value| value.len() > MAX_VALUE_BYTES)
        {
            return Err(invalid_data("sorted-run value exceeds the supported size"));
        }
    }
    for pair in records.windows(2) {
        match record_order(&pair[0], &pair[1]) {
            Ordering::Greater => return Err(invalid_data("sorted-run records are not ordered")),
            Ordering::Equal => {
                return Err(invalid_data(
                    "sorted run contains duplicate key and sequence versions",
                ));
            }
            Ordering::Less => {}
        }
    }
    Ok(())
}

fn make_index(records: &[Record]) -> Vec<(Vec<u8>, usize)> {
    let mut index = Vec::new();
    for (record_index, record) in records.iter().enumerate() {
        if index
            .last()
            .is_none_or(|(key, _): &(Vec<u8>, usize)| key != &record.key)
        {
            index.push((record.key.clone(), record_index));
        }
    }
    index
}

fn encode(records: &[Record]) -> io::Result<Vec<u8>> {
    let index = make_index(records);
    let record_count =
        u64::try_from(records.len()).map_err(|_| invalid_data("too many records in sorted run"))?;
    let index_count = u64::try_from(index.len())
        .map_err(|_| invalid_data("too many index entries in sorted run"))?;

    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    put_u32(&mut bytes, VERSION);
    put_u64(&mut bytes, record_count);
    put_u64(&mut bytes, index_count);
    let mut index_offsets = Vec::with_capacity(index.len());
    let mut record_index = 0;
    for record in records {
        let offset = u64::try_from(bytes.len())
            .map_err(|_| invalid_data("sorted-run file offset overflow"))?;
        if index
            .get(record_index)
            .is_some_and(|(key, _)| key == &record.key)
        {
            index_offsets.push((record.key.as_slice(), offset));
            record_index += 1;
        }
        put_u64(&mut bytes, record.sequence);
        put_u32(
            &mut bytes,
            u32::try_from(record.key.len())
                .map_err(|_| invalid_data("sorted-run key is too large"))?,
        );
        bytes.push(u8::from(record.value.is_some()));
        bytes.extend_from_slice(&record.key);
        if let Some(value) = &record.value {
            put_u32(
                &mut bytes,
                u32::try_from(value.len())
                    .map_err(|_| invalid_data("sorted-run value is too large"))?,
            );
            bytes.extend_from_slice(value);
        }
        if bytes.len() as u64 > MAX_RUN_BYTES - CHECKSUM_LEN as u64 {
            return Err(invalid_data("sorted run exceeds the supported size"));
        }
    }
    for ((key, _), (indexed_key, offset)) in index.iter().zip(index_offsets) {
        debug_assert_eq!(key.as_slice(), indexed_key);
        put_u32(
            &mut bytes,
            u32::try_from(key.len()).map_err(|_| invalid_data("sorted-run key is too large"))?,
        );
        bytes.extend_from_slice(key);
        put_u64(&mut bytes, offset);
        if bytes.len() as u64 > MAX_RUN_BYTES - CHECKSUM_LEN as u64 {
            return Err(invalid_data("sorted run exceeds the supported size"));
        }
    }
    let checksum = crc32(&bytes);
    put_u32(&mut bytes, checksum);
    Ok(bytes)
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, len: usize) -> io::Result<&'a [u8]> {
    let end = cursor
        .checked_add(len)
        .ok_or_else(|| invalid_data("sorted-run offset overflow"))?;
    let result = bytes
        .get(*cursor..end)
        .ok_or_else(|| invalid_data("truncated sorted-run field"))?;
    *cursor = end;
    Ok(result)
}

fn take_before<'a>(
    bytes: &'a [u8],
    cursor: &mut usize,
    limit: usize,
    len: usize,
) -> io::Result<&'a [u8]> {
    let end = cursor
        .checked_add(len)
        .ok_or_else(|| invalid_data("sorted-run offset overflow"))?;
    if end > limit {
        return Err(invalid_data("truncated sorted-run field"));
    }
    take(bytes, cursor, len)
}

fn take_u32(bytes: &[u8], cursor: &mut usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        take(bytes, cursor, 4)?
            .try_into()
            .expect("integer slice has fixed length"),
    ))
}

fn take_u64(bytes: &[u8], cursor: &mut usize) -> io::Result<u64> {
    Ok(u64::from_le_bytes(
        take(bytes, cursor, 8)?
            .try_into()
            .expect("integer slice has fixed length"),
    ))
}

fn take_u32_before(bytes: &[u8], cursor: &mut usize, limit: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        take_before(bytes, cursor, limit, 4)?
            .try_into()
            .expect("integer slice has fixed length"),
    ))
}

fn take_u64_before(bytes: &[u8], cursor: &mut usize, limit: usize) -> io::Result<u64> {
    Ok(u64::from_le_bytes(
        take_before(bytes, cursor, limit, 8)?
            .try_into()
            .expect("integer slice has fixed length"),
    ))
}

fn put_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut Vec<u8>, value: u64) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut checksum = !0_u32;
    for byte in bytes {
        checksum ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = 0_u32.wrapping_sub(checksum & 1);
            checksum = (checksum >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !checksum
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
