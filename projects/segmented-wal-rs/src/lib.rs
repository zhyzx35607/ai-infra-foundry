//! A small append-only WAL with bounded segments and explicit sync semantics.
//!
//! Segment files are named `segment-<id>.wal`. Each contains a checksummed,
//! versioned header followed by sequence-numbered records with CRC32 checksums.
//! The library supports one writer process per directory; clones or threads
//! sharing a [`Wal`] are serialized.

use crc32fast::Hasher;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const SEGMENT_MAGIC: &[u8; 8] = b"SWALRS01";
const RECORD_MAGIC: &[u8; 4] = b"WREC";
const FORMAT_VERSION: u16 = 1;
const SEGMENT_HEADER_LEN: u64 = 32;
const RECORD_HEADER_LEN: u64 = 20;

pub type Result<T> = std::result::Result<T, WalError>;

/// Durability guarantees made when [`Wal::append`] returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Durability {
    /// Call `sync_data` before acknowledging each append.
    SyncEach,
    /// Acknowledge after writing to the operating system page cache. Call
    /// [`Wal::sync`] to establish a durability boundary.
    Buffered,
    /// Concurrent appenders share a sync. Acknowledgement waits until either
    /// `max_batch` records are pending or `max_delay` elapses.
    GroupCommit {
        max_batch: usize,
        max_delay: Duration,
    },
}

#[derive(Clone, Debug)]
pub struct WalConfig {
    /// Maximum on-disk segment size, including the segment header.
    pub segment_size: u64,
    /// Maximum payload length for one record.
    pub max_record_size: u32,
    pub durability: Durability,
}

impl Default for WalConfig {
    fn default() -> Self {
        Self {
            segment_size: 4 * 1024 * 1024,
            max_record_size: 1024 * 1024,
            durability: Durability::SyncEach,
        }
    }
}

#[derive(Debug)]
pub enum WalError {
    Io(io::Error),
    InvalidConfig(String),
    Corruption {
        segment_id: u64,
        offset: u64,
        reason: String,
    },
    Poisoned,
    SequenceExhausted,
}

impl fmt::Display for WalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::InvalidConfig(message) => write!(f, "invalid WAL configuration: {message}"),
            Self::Corruption {
                segment_id,
                offset,
                reason,
            } => write!(
                f,
                "corruption in segment {segment_id} at byte {offset}: {reason}"
            ),
            Self::Poisoned => write!(f, "WAL state lock was poisoned"),
            Self::SequenceExhausted => write!(f, "record sequence space exhausted"),
        }
    }
}

impl std::error::Error for WalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for WalError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub sequence: u64,
    pub payload: Vec<u8>,
    pub segment_id: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoverySummary {
    pub records: u64,
    pub first_sequence: Option<u64>,
    pub last_sequence: Option<u64>,
    pub segments: u64,
    /// Bytes in an incomplete final segment tail. Recovery truncates these;
    /// inspection reports them without modifying files.
    pub truncated_bytes: u64,
    pub bytes_scanned: u64,
}

struct ScanOutput {
    summary: RecoverySummary,
    records: Vec<Record>,
    next_sequence: u64,
    next_segment_id: u64,
    last_segment_id: Option<u64>,
    last_segment_len: u64,
}

/// Inspect all records and report an incomplete final tail without modifying it.
pub fn inspect(path: impl AsRef<Path>, max_record_size: u32) -> Result<RecoverySummary> {
    Ok(scan(path.as_ref(), max_record_size, false, false)?.summary)
}

/// Truncate an incomplete final tail and return a recovery summary.
pub fn recover(path: impl AsRef<Path>, max_record_size: u32) -> Result<RecoverySummary> {
    fs::create_dir_all(path.as_ref())?;
    Ok(scan(path.as_ref(), max_record_size, true, false)?.summary)
}

/// Read the valid record prefix. A torn final tail is ignored but not changed.
pub fn read_all(path: impl AsRef<Path>, max_record_size: u32) -> Result<Vec<Record>> {
    Ok(scan(path.as_ref(), max_record_size, false, true)?.records)
}

struct WalState {
    directory: PathBuf,
    file: File,
    segment_id: u64,
    current_len: u64,
    next_sequence: u64,
    durable_sequence: u64,
    pending_records: usize,
    directory_dirty: bool,
    fatal_error: Option<String>,
}

/// A thread-safe WAL handle. Use one writer process per WAL directory.
pub struct Wal {
    config: WalConfig,
    state: Mutex<WalState>,
    changed: Condvar,
}

impl Wal {
    pub fn open(path: impl AsRef<Path>, config: WalConfig) -> Result<Self> {
        validate_config(&config)?;
        let directory = path.as_ref().to_path_buf();
        fs::create_dir_all(&directory)?;
        let scanned = scan(&directory, config.max_record_size, true, false)?;
        if scanned.last_segment_len > config.segment_size {
            return Err(WalError::InvalidConfig(format!(
                "existing segment is {} bytes, above configured segment_size {}",
                scanned.last_segment_len, config.segment_size
            )));
        }
        let durable_sequence = scanned.summary.last_sequence.unwrap_or(0);
        let (file, segment_id, current_len, directory_dirty) =
            if let Some(segment_id) = scanned.last_segment_id {
                let file = OpenOptions::new()
                    .read(true)
                    .append(true)
                    .open(segment_path(&directory, segment_id))?;
                (file, segment_id, scanned.last_segment_len, false)
            } else {
                let segment_id = scanned.next_segment_id;
                let mut file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(segment_path(&directory, segment_id))?;
                write_segment_header(&mut file, segment_id, scanned.next_sequence)?;
                (file, segment_id, SEGMENT_HEADER_LEN, true)
            };

        Ok(Self {
            config,
            state: Mutex::new(WalState {
                directory,
                file,
                segment_id,
                current_len,
                next_sequence: scanned.next_sequence,
                durable_sequence,
                pending_records: 0,
                directory_dirty,
                fatal_error: None,
            }),
            changed: Condvar::new(),
        })
    }

    /// Append a payload and return its monotonically increasing sequence.
    /// The return point's durability guarantee is determined by [`Durability`].
    pub fn append(&self, payload: &[u8]) -> Result<u64> {
        if payload.len() > self.config.max_record_size as usize {
            return Err(WalError::InvalidConfig(format!(
                "payload is {} bytes; maximum is {}",
                payload.len(),
                self.config.max_record_size
            )));
        }
        let mut state = self.lock_state()?;
        check_fatal(&state)?;
        let sequence = state.next_sequence;
        let next_sequence = sequence.checked_add(1).ok_or(WalError::SequenceExhausted)?;
        let record_len = RECORD_HEADER_LEN + payload.len() as u64;
        if state.current_len + record_len > self.config.segment_size {
            // A later explicit sync only owns the current file descriptor. Flush
            // the old segment before rotation so no buffered records become
            // unreachable from future sync calls.
            self.sync_locked(&mut state)?;
            self.rotate_locked(&mut state, sequence)?;
        }

        if let Err(err) = write_record(&mut state.file, sequence, payload) {
            set_fatal(&mut state, err.to_string());
            self.changed.notify_all();
            return Err(WalError::Io(err));
        }
        state.current_len += record_len;
        state.next_sequence = next_sequence;
        state.pending_records += 1;

        match self.config.durability {
            Durability::SyncEach => {
                self.sync_locked(&mut state)?;
                Ok(sequence)
            }
            Durability::Buffered => Ok(sequence),
            Durability::GroupCommit {
                max_batch,
                max_delay,
            } => self.wait_for_group_commit(state, sequence, max_batch, max_delay),
        }
    }

    /// Establish a durability boundary for all records appended before this call.
    pub fn sync(&self) -> Result<()> {
        let mut state = self.lock_state()?;
        check_fatal(&state)?;
        self.sync_locked(&mut state)
    }

    fn wait_for_group_commit(
        &self,
        mut state: MutexGuard<'_, WalState>,
        sequence: u64,
        max_batch: usize,
        max_delay: Duration,
    ) -> Result<u64> {
        let started = Instant::now();
        loop {
            check_fatal(&state)?;
            if state.durable_sequence >= sequence {
                return Ok(sequence);
            }
            if state.pending_records >= max_batch {
                self.sync_locked(&mut state)?;
                continue;
            }
            let remaining = max_delay.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                self.sync_locked(&mut state)?;
                continue;
            }
            let (next_state, timeout) = self
                .changed
                .wait_timeout(state, remaining)
                .map_err(|_| WalError::Poisoned)?;
            state = next_state;
            if timeout.timed_out() && state.durable_sequence < sequence {
                self.sync_locked(&mut state)?;
            }
        }
    }

    fn rotate_locked(&self, state: &mut WalState, first_sequence: u64) -> Result<()> {
        let new_id = state
            .segment_id
            .checked_add(1)
            .ok_or_else(|| WalError::InvalidConfig("segment id space exhausted".into()))?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(segment_path(&state.directory, new_id))?;
        if let Err(err) = write_segment_header(&mut file, new_id, first_sequence) {
            set_fatal(state, err.to_string());
            self.changed.notify_all();
            return Err(WalError::Io(err));
        }
        state.file = file;
        state.segment_id = new_id;
        state.current_len = SEGMENT_HEADER_LEN;
        state.directory_dirty = true;
        Ok(())
    }

    fn sync_locked(&self, state: &mut WalState) -> Result<()> {
        check_fatal(state)?;
        if state.pending_records == 0 && !state.directory_dirty {
            return Ok(());
        }
        if let Err(err) = state.file.sync_data() {
            set_fatal(state, err.to_string());
            self.changed.notify_all();
            return Err(WalError::Io(err));
        }
        if state.directory_dirty {
            if let Err(err) = sync_directory(&state.directory) {
                set_fatal(state, err.to_string());
                self.changed.notify_all();
                return Err(WalError::Io(err));
            }
            state.directory_dirty = false;
        }
        state.pending_records = 0;
        state.durable_sequence = state.next_sequence.saturating_sub(1);
        self.changed.notify_all();
        Ok(())
    }

    fn lock_state(&self) -> Result<MutexGuard<'_, WalState>> {
        self.state.lock().map_err(|_| WalError::Poisoned)
    }
}

fn validate_config(config: &WalConfig) -> Result<()> {
    let minimum = SEGMENT_HEADER_LEN + RECORD_HEADER_LEN + config.max_record_size as u64;
    if config.max_record_size == 0 {
        return Err(WalError::InvalidConfig(
            "max_record_size must be greater than zero".into(),
        ));
    }
    if config.segment_size < minimum {
        return Err(WalError::InvalidConfig(format!(
            "segment_size must be at least {minimum} bytes for the configured maximum record"
        )));
    }
    if let Durability::GroupCommit {
        max_batch,
        max_delay,
    } = config.durability
    {
        if max_batch == 0 || max_delay.is_zero() {
            return Err(WalError::InvalidConfig(
                "group commit requires nonzero max_batch and max_delay".into(),
            ));
        }
    }
    Ok(())
}

fn check_fatal(state: &WalState) -> Result<()> {
    if let Some(message) = &state.fatal_error {
        return Err(WalError::Io(io::Error::other(message.clone())));
    }
    Ok(())
}

fn set_fatal(state: &mut WalState, message: String) {
    state.fatal_error = Some(message);
}

fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn segment_path(directory: &Path, id: u64) -> PathBuf {
    directory.join(format!("segment-{id:020}.wal"))
}

fn write_segment_header(file: &mut File, segment_id: u64, first_sequence: u64) -> io::Result<()> {
    let mut header = [0_u8; SEGMENT_HEADER_LEN as usize];
    header[0..8].copy_from_slice(SEGMENT_MAGIC);
    header[8..10].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
    header[10..12].copy_from_slice(&(SEGMENT_HEADER_LEN as u16).to_le_bytes());
    header[12..20].copy_from_slice(&segment_id.to_le_bytes());
    header[20..28].copy_from_slice(&first_sequence.to_le_bytes());
    let checksum = crc32(&header[..28]);
    header[28..32].copy_from_slice(&checksum.to_le_bytes());
    file.write_all(&header)
}

fn write_record(file: &mut File, sequence: u64, payload: &[u8]) -> io::Result<()> {
    let mut header = [0_u8; RECORD_HEADER_LEN as usize];
    header[0..4].copy_from_slice(RECORD_MAGIC);
    header[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    header[8..16].copy_from_slice(&sequence.to_le_bytes());
    let checksum = record_crc(sequence, payload);
    header[16..20].copy_from_slice(&checksum.to_le_bytes());
    file.write_all(&header)?;
    file.write_all(payload)
}

fn record_crc(sequence: u64, payload: &[u8]) -> u32 {
    let mut hasher = Hasher::new();
    hasher.update(&sequence.to_le_bytes());
    hasher.update(payload);
    hasher.finalize()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut hasher = Hasher::new();
    hasher.update(bytes);
    hasher.finalize()
}

fn parse_segment_id(name: &str) -> Option<u64> {
    let middle = name.strip_prefix("segment-")?.strip_suffix(".wal")?;
    if middle.is_empty() || !middle.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    middle.parse().ok()
}

fn scan(
    directory: &Path,
    max_record_size: u32,
    truncate_tail: bool,
    retain: bool,
) -> Result<ScanOutput> {
    let mut files = Vec::new();
    let mut max_id = None;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(id) = parse_segment_id(name) {
            max_id = Some(max_id.map_or(id, |max: u64| max.max(id)));
            files.push((id, entry.path()));
        }
    }
    files.sort_by_key(|(id, _)| *id);

    let mut output = ScanOutput {
        summary: RecoverySummary::default(),
        records: Vec::new(),
        next_sequence: 1,
        next_segment_id: max_id.map_or(0, |id| id.saturating_add(1)),
        last_segment_id: None,
        last_segment_len: 0,
    };
    let file_count = files.len();
    for (index, (segment_id, path)) in files.into_iter().enumerate() {
        let is_last = index + 1 == file_count;
        let mut file = OpenOptions::new()
            .read(true)
            .write(truncate_tail && is_last)
            .open(&path)?;
        let original_len = file.metadata()?.len();
        output.summary.bytes_scanned = output.summary.bytes_scanned.saturating_add(original_len);
        if original_len < SEGMENT_HEADER_LEN {
            if is_last {
                let removed = original_len;
                if truncate_tail {
                    drop(file);
                    fs::remove_file(&path)?;
                    sync_directory(directory)?;
                }
                output.summary.truncated_bytes = removed;
                output.next_segment_id = max_id.map_or(0, |id| id.saturating_add(1));
                break;
            }
            return Err(corruption(
                segment_id,
                0,
                "incomplete segment header before later segment",
            ));
        }

        let mut header = [0_u8; SEGMENT_HEADER_LEN as usize];
        file.read_exact(&mut header)?;
        validate_segment_header(&header, segment_id, output.next_sequence)?;
        output.summary.segments += 1;
        output.last_segment_id = Some(segment_id);
        output.last_segment_len = original_len;

        let mut offset = SEGMENT_HEADER_LEN;
        while offset < original_len {
            let remaining = original_len - offset;
            if remaining < RECORD_HEADER_LEN {
                if !is_last {
                    return Err(corruption(
                        segment_id,
                        offset,
                        "incomplete record header before later segment",
                    ));
                }
                handle_torn_tail(
                    &mut file,
                    truncate_tail,
                    &mut output,
                    segment_id,
                    offset,
                    remaining,
                )?;
                break;
            }

            let mut record_header = [0_u8; RECORD_HEADER_LEN as usize];
            file.read_exact(&mut record_header)?;
            if &record_header[0..4] != RECORD_MAGIC {
                return Err(corruption(segment_id, offset, "invalid record magic"));
            }
            let payload_len = u32::from_le_bytes(record_header[4..8].try_into().unwrap());
            if payload_len > max_record_size {
                return Err(corruption(
                    segment_id,
                    offset,
                    &format!("record length {payload_len} exceeds maximum {max_record_size}"),
                ));
            }
            let record_sequence = u64::from_le_bytes(record_header[8..16].try_into().unwrap());
            let expected_crc = u32::from_le_bytes(record_header[16..20].try_into().unwrap());
            let total_len = RECORD_HEADER_LEN + u64::from(payload_len);
            if total_len > remaining {
                if !is_last {
                    return Err(corruption(
                        segment_id,
                        offset,
                        "incomplete record before later segment",
                    ));
                }
                let tail = original_len - offset;
                handle_torn_tail(
                    &mut file,
                    truncate_tail,
                    &mut output,
                    segment_id,
                    offset,
                    tail,
                )?;
                break;
            }
            if record_sequence != output.next_sequence {
                return Err(corruption(
                    segment_id,
                    offset,
                    &format!(
                        "sequence {}, expected {}",
                        record_sequence, output.next_sequence
                    ),
                ));
            }
            let mut payload = vec![0_u8; payload_len as usize];
            file.read_exact(&mut payload)?;
            if record_crc(record_sequence, &payload) != expected_crc {
                return Err(corruption(segment_id, offset, "record checksum mismatch"));
            }
            if output.summary.first_sequence.is_none() {
                output.summary.first_sequence = Some(record_sequence);
            }
            output.summary.last_sequence = Some(record_sequence);
            output.summary.records += 1;
            output.next_sequence = record_sequence
                .checked_add(1)
                .ok_or(WalError::SequenceExhausted)?;
            if retain {
                output.records.push(Record {
                    sequence: record_sequence,
                    payload,
                    segment_id,
                });
            }
            offset += total_len;
        }
        if is_last && truncate_tail && output.summary.truncated_bytes > 0 {
            output.last_segment_len = offset;
        }
    }
    Ok(output)
}

fn validate_segment_header(
    header: &[u8; SEGMENT_HEADER_LEN as usize],
    id: u64,
    expected_sequence: u64,
) -> Result<()> {
    if &header[0..8] != SEGMENT_MAGIC {
        return Err(corruption(id, 0, "invalid segment magic"));
    }
    let version = u16::from_le_bytes(header[8..10].try_into().unwrap());
    if version != FORMAT_VERSION {
        return Err(corruption(
            id,
            8,
            &format!("unsupported format version {version}"),
        ));
    }
    let header_len = u16::from_le_bytes(header[10..12].try_into().unwrap());
    if u64::from(header_len) != SEGMENT_HEADER_LEN {
        return Err(corruption(id, 10, "invalid segment header length"));
    }
    let stored_id = u64::from_le_bytes(header[12..20].try_into().unwrap());
    if stored_id != id {
        return Err(corruption(
            id,
            12,
            &format!("header segment id {stored_id} does not match filename"),
        ));
    }
    let first_sequence = u64::from_le_bytes(header[20..28].try_into().unwrap());
    if first_sequence != expected_sequence {
        return Err(corruption(
            id,
            20,
            &format!("segment starts at sequence {first_sequence}, expected {expected_sequence}"),
        ));
    }
    let stored_crc = u32::from_le_bytes(header[28..32].try_into().unwrap());
    if crc32(&header[..28]) != stored_crc {
        return Err(corruption(id, 28, "segment header checksum mismatch"));
    }
    Ok(())
}

fn handle_torn_tail(
    file: &mut File,
    truncate: bool,
    output: &mut ScanOutput,
    segment_id: u64,
    valid_len: u64,
    tail_len: u64,
) -> Result<()> {
    if truncate {
        file.set_len(valid_len)?;
        file.sync_all()?;
        output.last_segment_len = valid_len;
    }
    output.summary.truncated_bytes = tail_len;
    output.last_segment_id = Some(segment_id);
    Ok(())
}

fn corruption(segment_id: u64, offset: u64, reason: &str) -> WalError {
    WalError::Corruption {
        segment_id,
        offset,
        reason: reason.to_owned(),
    }
}
