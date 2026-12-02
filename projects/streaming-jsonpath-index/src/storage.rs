//! Versioned, checksummed persistence for JSONPath postings.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"JPINDEX\0";
const VERSION: u16 = 1;
const MAX_RECORDS: u64 = 100_000_000;
const MAX_STRING_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Scalar {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    String(String),
}

impl Scalar {
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        match value {
            serde_json::Value::Null => Some(Self::Null),
            serde_json::Value::Bool(value) => Some(Self::Bool(*value)),
            serde_json::Value::Number(value) => value
                .as_i64()
                .map(Self::I64)
                .or_else(|| value.as_u64().map(Self::U64))
                .or_else(|| {
                    value
                        .as_f64()
                        .filter(|number| number.is_finite())
                        .map(Self::F64)
                }),
            serde_json::Value::String(value) => Some(Self::String(value.clone())),
            serde_json::Value::Array(_) | serde_json::Value::Object(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Posting {
    pub path: String,
    pub value: Scalar,
    pub line: u64,
    pub byte_offset: u64,
}

/// Writes a deterministic index using a temporary file followed by atomic rename.
pub fn write_index(path: impl AsRef<Path>, postings: &[Posting]) -> io::Result<()> {
    let mut records = postings
        .iter()
        .map(encode_record)
        .collect::<io::Result<Vec<_>>>()?;
    records.sort();

    let count = u64::try_from(records.len()).map_err(|_| invalid_data("too many postings"))?;
    if count > MAX_RECORDS {
        return Err(invalid_data("posting count exceeds format limit"));
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&count.to_le_bytes());
    for record in records {
        bytes.extend_from_slice(&record);
    }
    let checksum = checksum(&bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());

    let destination = path.as_ref();
    let mut temporary = destination.as_os_str().to_os_string();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = std::path::PathBuf::from(temporary);
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, destination)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Reads and validates an index, rejecting unsupported versions and corruption.
pub fn read_index(path: impl AsRef<Path>) -> io::Result<Vec<Posting>> {
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    if bytes.len() < 8 + 2 + 8 + 8 {
        return Err(invalid_data("truncated index header"));
    }
    let payload_len = bytes.len() - 8;
    let stored_checksum = u64::from_le_bytes(bytes[payload_len..].try_into().unwrap());
    if checksum(&bytes[..payload_len]) != stored_checksum {
        return Err(invalid_data("index checksum mismatch"));
    }
    let mut cursor = Cursor::new(&bytes[..payload_len]);
    if cursor.take(8)? != MAGIC {
        return Err(invalid_data("invalid index magic"));
    }
    let version = cursor.u16()?;
    if version != VERSION {
        return Err(invalid_data("unsupported index version"));
    }
    let count = cursor.u64()?;
    if count > MAX_RECORDS {
        return Err(invalid_data("posting count exceeds format limit"));
    }
    let mut postings = Vec::with_capacity(
        usize::try_from(count).map_err(|_| invalid_data("posting count overflow"))?,
    );
    for _ in 0..count {
        postings.push(decode_record(&mut cursor)?);
    }
    if cursor.remaining() != 0 {
        return Err(invalid_data("unexpected bytes after postings"));
    }
    Ok(postings)
}

fn encode_record(posting: &Posting) -> io::Result<Vec<u8>> {
    if posting.path.len() > MAX_STRING_BYTES {
        return Err(invalid_data("path exceeds format limit"));
    }
    let mut bytes = Vec::with_capacity(posting.path.len() + 32);
    put_string(&mut bytes, &posting.path)?;
    match &posting.value {
        Scalar::Null => bytes.push(0),
        Scalar::Bool(value) => bytes.extend_from_slice(&[1, u8::from(*value)]),
        Scalar::I64(value) => {
            bytes.push(2);
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        Scalar::U64(value) => {
            bytes.push(3);
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        Scalar::F64(value) => {
            if !value.is_finite() {
                return Err(invalid_data("non-finite floating-point value"));
            }
            bytes.push(4);
            bytes.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        Scalar::String(value) => {
            bytes.push(5);
            put_string(&mut bytes, value)?;
        }
    }
    bytes.extend_from_slice(&posting.line.to_le_bytes());
    bytes.extend_from_slice(&posting.byte_offset.to_le_bytes());
    Ok(bytes)
}

fn decode_record(cursor: &mut Cursor<'_>) -> io::Result<Posting> {
    let path = cursor.string()?;
    let value = match cursor.u8()? {
        0 => Scalar::Null,
        1 => match cursor.u8()? {
            0 => Scalar::Bool(false),
            1 => Scalar::Bool(true),
            _ => return Err(invalid_data("invalid boolean value")),
        },
        2 => Scalar::I64(i64::from_le_bytes(cursor.take(8)?.try_into().unwrap())),
        3 => Scalar::U64(cursor.u64()?),
        4 => {
            let value = f64::from_bits(cursor.u64()?);
            if !value.is_finite() {
                return Err(invalid_data("non-finite floating-point value"));
            }
            Scalar::F64(value)
        }
        5 => Scalar::String(cursor.string()?),
        _ => return Err(invalid_data("unknown scalar type")),
    };
    Ok(Posting {
        path,
        value,
        line: cursor.u64()?,
        byte_offset: cursor.u64()?,
    })
}

fn put_string(out: &mut Vec<u8>, value: &str) -> io::Result<()> {
    if value.len() > MAX_STRING_BYTES {
        return Err(invalid_data("string exceeds format limit"));
    }
    let length = u32::try_from(value.len()).map_err(|_| invalid_data("string is too large"))?;
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn take(&mut self, length: usize) -> io::Result<&'a [u8]> {
        let end = self
            .position
            .checked_add(length)
            .ok_or_else(|| invalid_data("index offset overflow"))?;
        let slice = self
            .bytes
            .get(self.position..end)
            .ok_or_else(|| invalid_data("truncated index record"))?;
        self.position = end;
        Ok(slice)
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn string(&mut self) -> io::Result<String> {
        let length = u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize;
        if length > MAX_STRING_BYTES {
            return Err(invalid_data("string exceeds format limit"));
        }
        String::from_utf8(self.take(length)?.to_vec())
            .map_err(|_| invalid_data("invalid UTF-8 in index"))
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.position
    }
}

fn checksum(bytes: &[u8]) -> u64 {
    // FNV-1a 64-bit detects accidental corruption without external dependencies.
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_is_sorted_and_corruption_is_rejected() {
        let path = std::env::temp_dir().join(format!("jp-index-{}.bin", std::process::id()));
        let postings = vec![
            Posting {
                path: "$.z".into(),
                value: Scalar::String("end".into()),
                line: 2,
                byte_offset: 19,
            },
            Posting {
                path: "$.a".into(),
                value: Scalar::I64(-7),
                line: 1,
                byte_offset: 0,
            },
        ];
        write_index(&path, &postings).unwrap();
        let loaded = read_index(&path).unwrap();
        assert_eq!(loaded[0], postings[1]);
        assert_eq!(loaded[1], postings[0]);
        let mut damaged = fs::read(&path).unwrap();
        damaged[12] ^= 1;
        fs::write(&path, damaged).unwrap();
        assert_eq!(
            read_index(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let _ = fs::remove_file(path);
    }
}
