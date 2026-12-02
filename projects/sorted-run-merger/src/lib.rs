//! Bounded-memory merger for independently sorted, framed key/value runs.
//!
//! A run starts with `SKWRUN01`, a little-endian u32 metadata length, and UTF-8
//! metadata. Each frame is a little-endian u32 payload length followed by a
//! record: u32 key length, u32 value length, u8 flags (bit 0 means tombstone),
//! then key and value bytes. Output uses the same framing. Metadata must match
//! byte-for-byte across all inputs.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAGIC: &[u8; 8] = b"SKWRUN01";
const FLAG_TOMBSTONE: u8 = 1;
const FRAME_OVERHEAD: usize = 9;

#[derive(Clone, Debug)]
pub struct MergeOptions {
    /// Maximum number of records held by the heap, one per input stream.
    pub memory_limit_bytes: usize,
    /// Reject frame payloads larger than this value before allocating them.
    pub max_frame_bytes: usize,
    /// Drop the winning record when it is marked as a tombstone.
    pub suppress_tombstones: bool,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self {
            memory_limit_bytes: 8 * 1024 * 1024,
            max_frame_bytes: 16 * 1024 * 1024,
            suppress_tombstones: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub tombstone: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeStats {
    pub input_records: u64,
    pub output_records: u64,
    pub peak_buffered_records: usize,
    pub elapsed_micros: u128,
}

#[derive(Debug)]
pub enum MergeError {
    Io(io::Error),
    Invalid(String),
}

impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Invalid(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for MergeError {}

impl From<io::Error> for MergeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn invalid(message: impl Into<String>) -> MergeError {
    MergeError::Invalid(message.into())
}

fn read_u32(reader: &mut impl Read, context: &str) -> Result<u32, MergeError> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            invalid(format!("truncated {context}"))
        } else {
            MergeError::Io(error)
        }
    })?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_header(reader: &mut impl Read) -> Result<Vec<u8>, MergeError> {
    let mut magic = [0; 8];
    reader.read_exact(&mut magic).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            invalid("truncated run header")
        } else {
            MergeError::Io(error)
        }
    })?;
    if &magic != MAGIC {
        return Err(invalid("invalid run magic"));
    }
    let length = read_u32(reader, "metadata length")? as usize;
    if length > 1024 * 1024 {
        return Err(invalid("run metadata exceeds 1 MiB"));
    }
    let mut metadata = vec![0; length];
    reader.read_exact(&mut metadata).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            invalid("truncated run metadata")
        } else {
            MergeError::Io(error)
        }
    })?;
    std::str::from_utf8(&metadata).map_err(|_| invalid("run metadata is not UTF-8"))?;
    Ok(metadata)
}

fn write_header(writer: &mut impl Write, metadata: &[u8]) -> Result<(), MergeError> {
    let length = u32::try_from(metadata.len()).map_err(|_| invalid("metadata too large"))?;
    writer.write_all(MAGIC)?;
    writer.write_all(&length.to_le_bytes())?;
    writer.write_all(metadata)?;
    Ok(())
}

/// Write a new run, validating sorted order and encoding compatibility metadata.
pub fn write_run(
    path: impl AsRef<Path>,
    metadata: &str,
    records: &[Record],
) -> Result<(), MergeError> {
    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    write_header(&mut writer, metadata.as_bytes())?;
    let mut previous: Option<&[u8]> = None;
    for record in records {
        if previous.is_some_and(|key| key > record.key.as_slice()) {
            return Err(invalid("records are not sorted by key"));
        }
        write_frame(&mut writer, record)?;
        previous = Some(&record.key);
    }
    writer.flush()?;
    Ok(())
}

fn write_frame(writer: &mut impl Write, record: &Record) -> Result<(), MergeError> {
    let payload_len = FRAME_OVERHEAD
        .checked_add(record.key.len())
        .and_then(|size| size.checked_add(record.value.len()))
        .ok_or_else(|| invalid("frame length overflow"))?;
    let payload_len = u32::try_from(payload_len).map_err(|_| invalid("frame too large"))?;
    let key_len = u32::try_from(record.key.len()).map_err(|_| invalid("key too large"))?;
    let value_len = u32::try_from(record.value.len()).map_err(|_| invalid("value too large"))?;
    writer.write_all(&payload_len.to_le_bytes())?;
    writer.write_all(&key_len.to_le_bytes())?;
    writer.write_all(&value_len.to_le_bytes())?;
    writer.write_all(&[u8::from(record.tombstone)])?;
    writer.write_all(&record.key)?;
    writer.write_all(&record.value)?;
    Ok(())
}

struct RunReader {
    reader: BufReader<File>,
    previous_key: Option<Vec<u8>>,
    max_frame_bytes: usize,
}

impl RunReader {
    fn open(path: &Path, max_frame_bytes: usize) -> Result<(Self, Vec<u8>), MergeError> {
        let mut reader = BufReader::new(File::open(path)?);
        let metadata = read_header(&mut reader)?;
        Ok((
            Self {
                reader,
                previous_key: None,
                max_frame_bytes,
            },
            metadata,
        ))
    }

    fn next(&mut self) -> Result<Option<Record>, MergeError> {
        let mut length_bytes = [0; 4];
        match self.reader.read(&mut length_bytes[..1]) {
            Ok(0) => return Ok(None),
            Ok(1) => {}
            Ok(_) => unreachable!(),
            Err(error) => return Err(error.into()),
        }
        self.reader
            .read_exact(&mut length_bytes[1..])
            .map_err(|error| {
                if error.kind() == io::ErrorKind::UnexpectedEof {
                    invalid("truncated frame length")
                } else {
                    MergeError::Io(error)
                }
            })?;
        let length = u32::from_le_bytes(length_bytes) as usize;
        if length < FRAME_OVERHEAD || length > self.max_frame_bytes {
            return Err(invalid(format!("invalid frame length {length}")));
        }
        let mut payload = vec![0; length];
        self.reader.read_exact(&mut payload).map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                invalid("truncated frame payload")
            } else {
                MergeError::Io(error)
            }
        })?;
        let key_len = u32::from_le_bytes(payload[0..4].try_into().expect("fixed slice")) as usize;
        let value_len = u32::from_le_bytes(payload[4..8].try_into().expect("fixed slice")) as usize;
        let flags = payload[8];
        if flags & !FLAG_TOMBSTONE != 0
            || key_len
                .checked_add(value_len)
                .and_then(|n| n.checked_add(FRAME_OVERHEAD))
                != Some(length)
        {
            return Err(invalid("malformed frame fields"));
        }
        let key_end = 9 + key_len;
        let key = payload[9..key_end].to_vec();
        if self
            .previous_key
            .as_ref()
            .is_some_and(|previous| previous > &key)
        {
            return Err(invalid("run keys are not sorted"));
        }
        let value = payload[key_end..].to_vec();
        self.previous_key = Some(key.clone());
        Ok(Some(Record {
            key,
            value,
            tombstone: flags & FLAG_TOMBSTONE != 0,
        }))
    }
}

#[derive(Eq)]
struct HeapItem {
    record: Record,
    run_index: usize,
    sequence: u64,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.record.key == other.record.key
            && self.run_index == other.run_index
            && self.sequence == other.sequence
    }
}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse the order because BinaryHeap is a max-heap. Equal keys prefer
        // lower input index, then earlier position within that input.
        other
            .record
            .key
            .cmp(&self.record.key)
            .then_with(|| other.run_index.cmp(&self.run_index))
            .then_with(|| other.sequence.cmp(&self.sequence))
    }
}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Merge runs to `output_path`. The destination is replaced only after all
/// inputs have been consumed and validated successfully.
pub fn merge_runs<I, P>(
    inputs: I,
    output_path: impl AsRef<Path>,
    options: &MergeOptions,
) -> Result<MergeStats, MergeError>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    if options.max_frame_bytes < FRAME_OVERHEAD {
        return Err(invalid("max_frame_bytes must be at least 9"));
    }
    let paths: Vec<PathBuf> = inputs
        .into_iter()
        .map(|path| path.as_ref().to_path_buf())
        .collect();
    let output_path = output_path.as_ref();
    if paths.iter().any(|path| path == output_path) {
        return Err(invalid("output path must differ from every input"));
    }
    let fan_in = paths.len();
    let minimum = fan_in.saturating_mul(FRAME_OVERHEAD);
    if options.memory_limit_bytes < minimum {
        return Err(invalid(format!(
            "memory limit cannot hold one minimum frame per input (need at least {minimum} bytes)"
        )));
    }
    let started = Instant::now();
    let mut readers = Vec::with_capacity(fan_in);
    let mut common_metadata: Option<Vec<u8>> = None;
    for path in &paths {
        let (reader, metadata) = RunReader::open(path, options.max_frame_bytes)?;
        if common_metadata
            .as_ref()
            .is_some_and(|expected| expected != &metadata)
        {
            return Err(invalid("incompatible run metadata"));
        }
        common_metadata.get_or_insert(metadata);
        readers.push(reader);
    }
    if fan_in > 0 && options.memory_limit_bytes / fan_in < FRAME_OVERHEAD {
        return Err(invalid(
            "memory limit cannot hold one minimum frame per input",
        ));
    }

    let mut heap = BinaryHeap::with_capacity(fan_in);
    let mut sequences = vec![0u64; fan_in];
    let mut stats = MergeStats::default();
    for (index, reader) in readers.iter_mut().enumerate() {
        if let Some(record) = reader.next()? {
            stats.input_records += 1;
            heap.push(HeapItem {
                record,
                run_index: index,
                sequence: 0,
            });
        }
    }
    stats.peak_buffered_records = heap.len();

    let temp_path = temporary_sibling(output_path);
    let write_result = (|| -> Result<(), MergeError> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        let mut writer = BufWriter::new(file);
        if let Some(metadata) = &common_metadata {
            write_header(&mut writer, metadata)?;
        }
        while let Some(item) = heap.pop() {
            if !(options.suppress_tombstones && item.record.tombstone) {
                write_frame(&mut writer, &item.record)?;
                stats.output_records += 1;
            }
            if let Some(record) = readers[item.run_index].next()? {
                stats.input_records += 1;
                sequences[item.run_index] += 1;
                heap.push(HeapItem {
                    record,
                    run_index: item.run_index,
                    sequence: sequences[item.run_index],
                });
                stats.peak_buffered_records = stats.peak_buffered_records.max(heap.len());
            }
        }
        writer.flush()?;
        writer.get_ref().sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp_path, output_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(error.into());
    }
    stats.elapsed_micros = started.elapsed().as_micros();
    Ok(stats)
}

fn temporary_sibling(output: &Path) -> PathBuf {
    let name = output.file_name().unwrap_or_default().to_string_lossy();
    output.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMP_NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
}

static TEMP_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Read all records from a run. Intended for consumers and small fixtures.
pub fn read_run(path: impl AsRef<Path>) -> Result<(String, Vec<Record>), MergeError> {
    let (mut reader, metadata) = RunReader::open(path.as_ref(), u32::MAX as usize)?;
    let metadata = String::from_utf8(metadata).map_err(|_| invalid("metadata is not UTF-8"))?;
    let mut records = Vec::new();
    while let Some(record) = reader.next()? {
        records.push(record);
    }
    Ok((metadata, records))
}
