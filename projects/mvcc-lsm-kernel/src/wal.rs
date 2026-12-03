//! Checksummed, append-only write-ahead log for atomic batches.
//!
//! A frame is `magic | payload length | payload | crc32`, all integers little
//! endian. The checksum covers the magic, length, and payload. A torn final
//! header or frame is discarded during recovery; a complete frame with an
//! invalid checksum or payload is always reported as corruption.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

const MAGIC: [u8; 4] = *b"MVW1";
const HEADER_LEN: u64 = 12;
const CHECKSUM_LEN: u64 = 4;
const MAX_PAYLOAD_LEN: usize = 64 * 1024 * 1024;

/// One atomic mutation in a batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Operation {
    Put(Vec<u8>, Vec<u8>),
    Delete(Vec<u8>),
}

/// An atomic collection of mutations with a database-wide sequence number.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Batch {
    pub sequence: u64,
    pub operations: Vec<Operation>,
}

/// An append-only WAL. Each successful append is synchronized before return.
pub struct Wal {
    file: File,
    last_sequence: Option<u64>,
    bytes_written: u64,
}

impl Wal {
    /// Open a WAL, recovering every complete batch and removing a torn tail.
    pub fn open(path: impl AsRef<Path>) -> io::Result<(Self, Vec<Batch>)> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let file_len = file.metadata()?.len();
        let mut offset = 0_u64;
        let mut batches = Vec::new();
        let mut last_sequence: Option<u64> = None;

        while offset < file_len {
            let remaining = file_len - offset;
            if remaining < HEADER_LEN {
                truncate_torn_tail(&mut file, offset)?;
                break;
            }

            file.seek(SeekFrom::Start(offset))?;
            let mut header = [0_u8; HEADER_LEN as usize];
            file.read_exact(&mut header)?;
            if header[..4] != MAGIC {
                return Err(corrupt(offset, "invalid frame magic"));
            }
            let header_checksum = u32::from_le_bytes(header[8..12].try_into().unwrap());
            if crc32(&header[..8]) != header_checksum {
                return Err(corrupt(offset, "frame header checksum mismatch"));
            }
            let payload_len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
            if payload_len > MAX_PAYLOAD_LEN {
                return Err(corrupt(offset, "frame exceeds the maximum payload size"));
            }

            let frame_len = HEADER_LEN + payload_len as u64 + CHECKSUM_LEN;
            if remaining < frame_len {
                truncate_torn_tail(&mut file, offset)?;
                break;
            }

            let mut payload = vec![0_u8; payload_len];
            file.read_exact(&mut payload)?;
            let mut stored_checksum = [0_u8; 4];
            file.read_exact(&mut stored_checksum)?;
            let expected_checksum = u32::from_le_bytes(stored_checksum);
            let actual_checksum = checksum(&header, &payload);
            if actual_checksum != expected_checksum {
                return Err(corrupt(offset, "frame checksum mismatch"));
            }

            let batch = decode_batch(&payload).map_err(|why| corrupt(offset, why))?;
            let expected_sequence = match last_sequence {
                Some(previous) => previous
                    .checked_add(1)
                    .ok_or_else(|| corrupt(offset, "batch sequence exhausted"))?,
                None => 1,
            };
            if batch.sequence != expected_sequence {
                return Err(corrupt(offset, "batch sequence is not contiguous"));
            }
            last_sequence = Some(batch.sequence);
            batches.push(batch);
            offset += frame_len;
        }

        file.seek(SeekFrom::End(0))?;
        Ok((
            Self {
                file,
                last_sequence,
                bytes_written: 0,
            },
            batches,
        ))
    }

    /// Append and synchronize a complete batch before acknowledging it.
    pub fn append(&mut self, batch: &Batch) -> io::Result<()> {
        let expected_sequence = match self.last_sequence {
            Some(previous) => previous.checked_add(1).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "WAL sequence exhausted")
            })?,
            None => 1,
        };
        if batch.sequence != expected_sequence {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "batch sequence must be the next WAL sequence",
            ));
        }

        let payload = encode_batch(batch)?;
        let payload_len = u32::try_from(payload.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "batch payload is too large")
        })?;
        let mut header = [0_u8; HEADER_LEN as usize];
        header[..4].copy_from_slice(&MAGIC);
        header[4..8].copy_from_slice(&payload_len.to_le_bytes());
        let header_checksum = crc32(&header[..8]).to_le_bytes();
        header[8..12].copy_from_slice(&header_checksum);
        let frame_checksum = checksum(&header, &payload).to_le_bytes();

        let frame_start = self.file.seek(SeekFrom::End(0))?;
        let write_result = (|| {
            self.file.write_all(&header)?;
            self.file.write_all(&payload)?;
            self.file.write_all(&frame_checksum)?;
            self.file.sync_data()
        })();
        if let Err(error) = write_result {
            // Keep this live handle usable after an ordinary write error. A
            // process crash is handled by open()'s torn-tail recovery.
            self.file.set_len(frame_start)?;
            self.file.sync_all()?;
            self.file.seek(SeekFrom::End(0))?;
            return Err(error);
        }

        self.bytes_written = self
            .bytes_written
            .saturating_add(HEADER_LEN + payload.len() as u64 + CHECKSUM_LEN);
        self.last_sequence = Some(batch.sequence);
        Ok(())
    }

    /// Bytes appended by this handle since it was opened.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }
}

fn truncate_torn_tail(file: &mut File, valid_len: u64) -> io::Result<()> {
    file.set_len(valid_len)?;
    file.sync_all()?;
    Ok(())
}

fn corrupt(offset: u64, message: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("WAL corruption at byte {offset}: {message}"),
    )
}

fn encode_batch(batch: &Batch) -> io::Result<Vec<u8>> {
    let op_count = u32::try_from(batch.operations.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many operations in batch"))?;
    let mut payload = Vec::new();
    payload.extend_from_slice(&batch.sequence.to_le_bytes());
    payload.extend_from_slice(&op_count.to_le_bytes());
    for operation in &batch.operations {
        match operation {
            Operation::Put(key, value) => {
                payload.push(1);
                append_bytes(&mut payload, key)?;
                append_bytes(&mut payload, value)?;
            }
            Operation::Delete(key) => {
                payload.push(2);
                append_bytes(&mut payload, key)?;
            }
        }
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "batch payload exceeds the maximum frame size",
            ));
        }
    }
    Ok(payload)
}

fn append_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "key/value is too large"))?;
    if out
        .len()
        .checked_add(4)
        .and_then(|size| size.checked_add(bytes.len()))
        .is_none_or(|size| size > MAX_PAYLOAD_LEN)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch payload exceeds the maximum frame size",
        ));
    }
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn decode_batch(payload: &[u8]) -> Result<Batch, &'static str> {
    let mut cursor = Cursor {
        bytes: payload,
        at: 0,
    };
    let sequence = cursor.u64()?;
    let op_count = cursor.u32()? as usize;
    // Every operation requires at least a tag and a 4-byte key length. This
    // guards against a corrupt count causing an unbounded allocation.
    if op_count > cursor.remaining() / 5 {
        return Err("operation count exceeds payload contents");
    }
    let mut operations = Vec::with_capacity(op_count);
    for _ in 0..op_count {
        let tag = cursor.byte()?;
        let key = cursor.bytes()?.to_vec();
        let operation = match tag {
            1 => Operation::Put(key, cursor.bytes()?.to_vec()),
            2 => Operation::Delete(key),
            _ => return Err("unknown operation tag"),
        };
        operations.push(operation);
    }
    if cursor.remaining() != 0 {
        return Err("trailing bytes in batch payload");
    }
    Ok(Batch {
        sequence,
        operations,
    })
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn byte(&mut self) -> Result<u8, &'static str> {
        let value = *self.bytes.get(self.at).ok_or("truncated batch payload")?;
        self.at += 1;
        Ok(value)
    }

    fn u32(&mut self) -> Result<u32, &'static str> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, &'static str> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn bytes(&mut self) -> Result<&[u8], &'static str> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    fn take(&mut self, len: usize) -> Result<&[u8], &'static str> {
        let end = self
            .at
            .checked_add(len)
            .ok_or("batch payload length overflow")?;
        let bytes = self
            .bytes
            .get(self.at..end)
            .ok_or("truncated batch payload")?;
        self.at = end;
        Ok(bytes)
    }
}

fn checksum(header: &[u8; HEADER_LEN as usize], payload: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for byte in header.iter().chain(payload) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = 0_u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = 0_u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::{Batch, Operation, Wal};
    use std::fs;
    use std::io;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempFile(PathBuf);

    impl TempFile {
        fn new() -> io::Result<Self> {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let directory = PathBuf::from(format!(".wal-test-{}-{id}", std::process::id()));
            fs::create_dir_all(&directory)?;
            Ok(Self(directory.join("wal.log")))
        }

        fn path(&self) -> &PathBuf {
            &self.0
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            if let Some(directory) = self.0.parent() {
                let _ = fs::remove_dir_all(directory);
            }
        }
    }

    fn sample(sequence: u64) -> Batch {
        Batch {
            sequence,
            operations: vec![
                Operation::Put(b"a".to_vec(), b"one".to_vec()),
                Operation::Delete(b"gone".to_vec()),
            ],
        }
    }

    #[test]
    fn round_trips_batches_and_discards_only_a_torn_tail() -> io::Result<()> {
        let path = TempFile::new()?;
        let (mut wal, _) = Wal::open(path.path())?;
        wal.append(&sample(1))?;
        wal.append(&sample(2))?;
        drop(wal);

        let original = fs::read(path.path())?;
        fs::write(path.path(), &original[..original.len() - 2])?;
        let (wal, recovered) = Wal::open(path.path())?;
        assert_eq!(recovered, vec![sample(1)]);
        assert_eq!(fs::metadata(path.path())?.len(), original.len() as u64 / 2);
        drop(wal);
        Ok(())
    }

    #[test]
    fn complete_corrupt_frames_are_rejected_even_at_the_tail() -> io::Result<()> {
        let path = TempFile::new()?;
        let (mut wal, _) = Wal::open(path.path())?;
        wal.append(&sample(1))?;
        drop(wal);
        let mut bytes = fs::read(path.path())?;
        let last = bytes.len() - 1;
        bytes[last] ^= 0x80;
        fs::write(path.path(), bytes)?;

        let error = match Wal::open(path.path()) {
            Ok(_) => panic!("corrupt WAL was accepted"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        Ok(())
    }

    #[test]
    fn corruption_before_a_later_complete_frame_is_rejected() -> io::Result<()> {
        let path = TempFile::new()?;
        let (mut wal, _) = Wal::open(path.path())?;
        wal.append(&sample(1))?;
        wal.append(&sample(2))?;
        drop(wal);
        let mut bytes = fs::read(path.path())?;
        bytes[12] ^= 0x01;
        fs::write(path.path(), bytes)?;

        let error = match Wal::open(path.path()) {
            Ok(_) => panic!("corrupt WAL was accepted"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        Ok(())
    }
}
