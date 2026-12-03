//! Bounded, versioned serialization for this crate's adaptive bitmap format.
//!
//! This format is deliberately project-specific and does not claim Roaring
//! wire compatibility.

use crate::{BitmapSet, Container};
use std::fmt;

const MAGIC: &[u8; 4] = b"ABMC";
const VERSION: u16 = 1;
const HEADER_LEN: usize = 24;
const RECORD_HEADER_LEN: usize = 12;
const MAX_CONTAINERS: usize = 65_536;
const MAX_ENCODED_BYTES: usize = 1_073_741_824;

const ARRAY_TAG: u8 = 0;
const BITMAP_TAG: u8 = 1;
const RUN_TAG: u8 = 2;

/// Failures reported when decoding a serialized bitmap set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    TooLarge,
    Truncated,
    BadMagic,
    UnsupportedVersion(u16),
    InvalidHeader,
    InvalidLength,
    TooManyContainers,
    InvalidRecord,
    NonCanonical,
    InvalidSet,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "encoded bitmap exceeds the size limit"),
            Self::Truncated => write!(f, "encoded bitmap is truncated"),
            Self::BadMagic => write!(f, "encoded bitmap has an invalid magic value"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported bitmap encoding version {version}")
            }
            Self::InvalidHeader => write!(f, "encoded bitmap has an invalid header"),
            Self::InvalidLength => write!(f, "encoded bitmap contains an invalid length"),
            Self::TooManyContainers => write!(f, "encoded bitmap has too many containers"),
            Self::InvalidRecord => write!(f, "encoded bitmap contains an invalid container"),
            Self::NonCanonical => write!(f, "encoded bitmap is not in canonical form"),
            Self::InvalidSet => write!(f, "decoded containers do not form a valid bitmap set"),
        }
    }
}

impl std::error::Error for CodecError {}

/// Serialize a set in deterministic key order with a checked, bounded header.
pub fn encode(set: &BitmapSet) -> Vec<u8> {
    let mut payload = Vec::new();
    let mut container_count = 0u32;

    for (key, container) in set.iter_containers() {
        container_count += 1;
        let (tag, cardinality, body_len) = match container {
            Container::Array(values) => (ARRAY_TAG, values.len() as u32, values.len() * 2),
            Container::Bitmap(words) => (
                BITMAP_TAG,
                words.iter().map(|word| word.count_ones()).sum(),
                words.len() * 8,
            ),
            Container::Run(runs) => (
                RUN_TAG,
                runs.iter().map(|run| run.len).sum(),
                runs.len() * 6,
            ),
        };
        payload.extend_from_slice(&key.to_le_bytes());
        payload.push(tag);
        payload.push(0); // Reserved; must remain zero in version 1.
        payload.extend_from_slice(&cardinality.to_le_bytes());
        payload.extend_from_slice(&(body_len as u32).to_le_bytes());
        match container {
            Container::Array(values) => {
                for value in values {
                    payload.extend_from_slice(&value.to_le_bytes());
                }
            }
            Container::Bitmap(words) => {
                for word in words {
                    payload.extend_from_slice(&word.to_le_bytes());
                }
            }
            Container::Run(runs) => {
                for run in runs {
                    payload.extend_from_slice(&run.start.to_le_bytes());
                    payload.extend_from_slice(&run.len.to_le_bytes());
                }
            }
        }
    }

    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // Reserved flags.
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(&container_count.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Reserved.
    out.extend_from_slice(&payload);
    out
}

/// Decode a version-1 bitmap, rejecting oversized, malformed, or noncanonical input.
pub fn decode(bytes: &[u8]) -> Result<BitmapSet, CodecError> {
    if bytes.len() > MAX_ENCODED_BYTES {
        return Err(CodecError::TooLarge);
    }
    if bytes.len() < HEADER_LEN {
        return Err(CodecError::Truncated);
    }
    if &bytes[..4] != MAGIC {
        return Err(CodecError::BadMagic);
    }
    let version = read_u16(bytes, 4)?;
    if version != VERSION {
        return Err(CodecError::UnsupportedVersion(version));
    }
    if read_u16(bytes, 6)? != 0 || read_u32(bytes, 20)? != 0 {
        return Err(CodecError::InvalidHeader);
    }
    let payload_len = usize::try_from(read_u64(bytes, 8)?).map_err(|_| CodecError::TooLarge)?;
    let count = usize::try_from(read_u32(bytes, 16)?).map_err(|_| CodecError::TooManyContainers)?;
    if count > MAX_CONTAINERS {
        return Err(CodecError::TooManyContainers);
    }
    if payload_len > MAX_ENCODED_BYTES - HEADER_LEN {
        return Err(CodecError::TooLarge);
    }
    if HEADER_LEN.checked_add(payload_len) != Some(bytes.len()) {
        return if HEADER_LEN
            .checked_add(payload_len)
            .is_some_and(|length| length > bytes.len())
        {
            Err(CodecError::Truncated)
        } else {
            Err(CodecError::InvalidLength)
        };
    }

    let mut cursor = HEADER_LEN;
    let mut entries = Vec::with_capacity(count);
    let mut previous_key = None;
    for _ in 0..count {
        let record_end = cursor
            .checked_add(RECORD_HEADER_LEN)
            .ok_or(CodecError::InvalidLength)?;
        if record_end > bytes.len() {
            return Err(CodecError::Truncated);
        }
        let key = read_u16(bytes, cursor)?;
        let tag = bytes[cursor + 2];
        if bytes[cursor + 3] != 0 {
            return Err(CodecError::InvalidRecord);
        }
        let cardinality = read_u32(bytes, cursor + 4)?;
        let body_len =
            usize::try_from(read_u32(bytes, cursor + 8)?).map_err(|_| CodecError::InvalidLength)?;
        if cardinality == 0 || cardinality > crate::CONTAINER_BITS {
            return Err(CodecError::InvalidRecord);
        }
        cursor = record_end;
        if previous_key.is_some_and(|previous| key <= previous) {
            return Err(CodecError::NonCanonical);
        }
        previous_key = Some(key);
        let body_end = cursor
            .checked_add(body_len)
            .ok_or(CodecError::InvalidLength)?;
        if body_end > bytes.len() {
            return Err(CodecError::Truncated);
        }
        let body = &bytes[cursor..body_end];
        cursor = body_end;

        let container = match tag {
            ARRAY_TAG => {
                let expected_len = usize::try_from(cardinality)
                    .ok()
                    .and_then(|size| size.checked_mul(2))
                    .ok_or(CodecError::InvalidLength)?;
                if cardinality == 0 || body_len != expected_len {
                    return Err(CodecError::InvalidLength);
                }
                let mut values = Vec::with_capacity(cardinality as usize);
                let (pairs, remainder) = body.as_chunks::<2>();
                if !remainder.is_empty() {
                    return Err(CodecError::InvalidLength);
                }
                for pair in pairs {
                    values.push(u16::from_le_bytes([pair[0], pair[1]]));
                }
                if values.windows(2).any(|pair| pair[0] >= pair[1]) {
                    return Err(CodecError::NonCanonical);
                }
                Container::Array(values)
            }
            BITMAP_TAG => {
                if body_len != 1024 * 8 {
                    return Err(CodecError::InvalidLength);
                }
                let mut words = Vec::with_capacity(1024);
                let mut actual_cardinality = 0u32;
                let (chunks, remainder) = body.as_chunks::<8>();
                if !remainder.is_empty() {
                    return Err(CodecError::InvalidLength);
                }
                for chunk in chunks {
                    let word = u64::from_le_bytes(*chunk);
                    actual_cardinality = actual_cardinality.saturating_add(word.count_ones());
                    words.push(word);
                }
                if actual_cardinality != cardinality || cardinality == 0 {
                    return Err(CodecError::InvalidRecord);
                }
                Container::Bitmap(words)
            }
            RUN_TAG => {
                if body_len == 0 || body_len % 6 != 0 {
                    return Err(CodecError::InvalidLength);
                }
                let run_count = body_len / 6;
                if run_count > cardinality as usize || run_count > crate::CONTAINER_BITS as usize {
                    return Err(CodecError::InvalidRecord);
                }
                let mut runs = Vec::with_capacity(run_count);
                let mut actual_cardinality = 0u32;
                let (chunks, remainder) = body.as_chunks::<6>();
                if !remainder.is_empty() {
                    return Err(CodecError::InvalidLength);
                }
                for chunk in chunks {
                    let start = u16::from_le_bytes([chunk[0], chunk[1]]);
                    let len = u32::from_le_bytes([chunk[2], chunk[3], chunk[4], chunk[5]]);
                    actual_cardinality = actual_cardinality
                        .checked_add(len)
                        .ok_or(CodecError::InvalidRecord)?;
                    runs.push(crate::Run { start, len });
                }
                if actual_cardinality != cardinality || cardinality == 0 {
                    return Err(CodecError::InvalidRecord);
                }
                Container::Run(runs)
            }
            _ => return Err(CodecError::InvalidRecord),
        };
        if !container.validate() {
            return Err(CodecError::NonCanonical);
        }
        entries.push((key, container));
    }
    if cursor != bytes.len() {
        return Err(CodecError::InvalidLength);
    }
    BitmapSet::from_containers(entries).map_err(|_| CodecError::InvalidSet)
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, CodecError> {
    let end = offset.checked_add(2).ok_or(CodecError::InvalidLength)?;
    let part = bytes.get(offset..end).ok_or(CodecError::Truncated)?;
    Ok(u16::from_le_bytes([part[0], part[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, CodecError> {
    let end = offset.checked_add(4).ok_or(CodecError::InvalidLength)?;
    let part = bytes.get(offset..end).ok_or(CodecError::Truncated)?;
    Ok(u32::from_le_bytes(
        part.try_into().map_err(|_| CodecError::Truncated)?,
    ))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, CodecError> {
    let end = offset.checked_add(8).ok_or(CodecError::InvalidLength)?;
    let part = bytes.get(offset..end).ok_or(CodecError::Truncated)?;
    Ok(u64::from_le_bytes(
        part.try_into().map_err(|_| CodecError::Truncated)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_with(container: Container) -> BitmapSet {
        BitmapSet::from_containers(vec![(7, container)]).expect("test container is canonical")
    }

    #[test]
    fn round_trips_array_bitmap_and_run_containers() {
        let array = set_with(Container::Array(vec![1, 9, 65_535]));
        let bitmap = set_with(Container::Bitmap(vec![0x5555_5555_5555_5555; 1024]));
        let run = set_with(Container::Run(vec![crate::Run {
            start: 4,
            len: 40_000,
        }]));

        for original in [&array, &bitmap, &run] {
            let bytes = encode(original);
            assert_eq!(decode(&bytes).unwrap(), *original);
        }
    }

    #[test]
    fn rejects_bad_declared_lengths_truncation_and_trailing_data() {
        let bytes = encode(&set_with(Container::Array(vec![1, 8])));
        let mut bad_payload_length = bytes.clone();
        bad_payload_length[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(decode(&bad_payload_length), Err(CodecError::TooLarge));

        let mut bad_body_length = bytes.clone();
        bad_body_length[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&bad_body_length), Err(CodecError::Truncated));

        let mut oversized_cardinality = bytes.clone();
        oversized_cardinality[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            decode(&oversized_cardinality),
            Err(CodecError::InvalidRecord)
        );

        assert_eq!(
            decode(&bytes[..bytes.len() - 1]),
            Err(CodecError::Truncated)
        );
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(decode(&trailing), Err(CodecError::InvalidLength));
    }
}
