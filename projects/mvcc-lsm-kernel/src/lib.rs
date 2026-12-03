//! A small, single-process MVCC LSM engine for durable point and range access.
//!
//! Each acknowledged batch is one checksummed WAL frame. Flushes publish an
//! immutable sorted run before atomically replacing the checksummed manifest.
//! The WAL is retained, so recovery can replay only batches newer than the
//! manifest checkpoint.

pub mod sstable;
pub mod verify;
pub mod wal;

use sstable::{Record, Run};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wal::{Batch, Operation, Wal};

const MANIFEST_NAME: &str = "MANIFEST";
const WAL_NAME: &str = "wal.log";
const MANIFEST_TEMP_NAME: &str = "MANIFEST.tmp";
const MANIFEST_MAGIC: &[u8; 8] = b"MVLSM\0\x01\0";
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mutation {
    Put { key: Vec<u8>, value: Vec<u8> },
    Delete { key: Vec<u8> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashPoint {
    AfterRunFileSync,
    AfterRunRename,
    AfterManifestFileSync,
    AfterManifestRename,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub wal_bytes_written: u64,
    pub run_bytes_written: u64,
    pub manifest_bytes_written: u64,
    pub point_run_reads: u64,
    pub scan_run_reads: u64,
    pub records_examined: u64,
}

#[derive(Clone, Debug)]
struct Manifest {
    checkpoint_sequence: u64,
    next_run_id: u64,
    runs: Vec<String>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            checkpoint_sequence: 0,
            next_run_id: 1,
            runs: Vec::new(),
        }
    }
}

/// An MVCC read timestamp. Clones remain registered until the last clone drops.
#[derive(Debug)]
pub struct Snapshot {
    sequence: u64,
    active: Arc<Mutex<BTreeMap<u64, usize>>>,
}

impl Snapshot {
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
}

impl Clone for Snapshot {
    fn clone(&self) -> Self {
        let mut active = self.active.lock().expect("snapshot registry poisoned");
        *active.entry(self.sequence).or_default() += 1;
        Self {
            sequence: self.sequence,
            active: Arc::clone(&self.active),
        }
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock() {
            if let Some(count) = active.get_mut(&self.sequence) {
                *count -= 1;
                if *count == 0 {
                    active.remove(&self.sequence);
                }
            }
        }
    }
}

/// A database handle. Concurrent or multi-process writers are intentionally unsupported.
pub struct Store {
    directory: PathBuf,
    manifest: Manifest,
    wal: Wal,
    runs: Vec<(String, Run)>,
    memtable: BTreeMap<Vec<u8>, Vec<Record>>,
    sequence: u64,
    active_snapshots: Arc<Mutex<BTreeMap<u64, usize>>>,
    stats: Stats,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let directory = path.as_ref().to_path_buf();
        let existed = directory.exists();
        fs::create_dir_all(&directory)?;
        if !existed {
            sync_parent(&directory)?;
        }

        let manifest_path = directory.join(MANIFEST_NAME);
        let manifest = if manifest_path.exists() {
            read_manifest(&manifest_path)?
        } else {
            let manifest = Manifest::default();
            publish_initial_manifest(&directory, &manifest)?;
            manifest
        };

        let mut runs = Vec::with_capacity(manifest.runs.len());
        for name in &manifest.runs {
            validate_run_name(name)?;
            let run = Run::open(directory.join(name))?;
            runs.push((name.clone(), run));
        }

        let wal_path = directory.join(WAL_NAME);
        let wal_existed = wal_path.exists();
        let (wal, batches) = Wal::open(&wal_path)?;
        if !wal_existed {
            // A synced WAL file is not durable if its directory entry is not.
            sync_directory(&directory)?;
        }
        let mut memtable: BTreeMap<Vec<u8>, Vec<Record>> = BTreeMap::new();
        let mut sequence = manifest.checkpoint_sequence;
        for batch in batches {
            if batch.sequence <= manifest.checkpoint_sequence {
                continue;
            }
            if batch.sequence <= sequence {
                return Err(invalid_data("WAL sequence numbers are not increasing"));
            }
            apply_batch(&mut memtable, &batch);
            sequence = batch.sequence;
        }

        Ok(Self {
            directory,
            manifest,
            wal,
            runs,
            memtable,
            sequence,
            active_snapshots: Arc::new(Mutex::new(BTreeMap::new())),
            stats: Stats::default(),
        })
    }

    /// Append and sync a complete batch before exposing any of its mutations.
    pub fn write_batch(&mut self, mutations: Vec<Mutation>) -> io::Result<u64> {
        let mut collapsed = BTreeMap::new();
        for mutation in mutations {
            match mutation {
                Mutation::Put { key, value } => {
                    collapsed.insert(key, Some(value));
                }
                Mutation::Delete { key } => {
                    collapsed.insert(key, None);
                }
            }
        }
        for (key, value) in &collapsed {
            if key.len() > sstable::MAX_KEY_BYTES
                || value
                    .as_ref()
                    .is_some_and(|value| value.len() > sstable::MAX_VALUE_BYTES)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "key or value exceeds the sorted-run size limit",
                ));
            }
        }
        if collapsed.is_empty() {
            return Ok(self.sequence);
        }
        let next_sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| invalid_data("sequence number exhausted"))?;
        let operations: Vec<Operation> = collapsed
            .iter()
            .map(|(key, value)| match value {
                Some(value) => Operation::Put(key.clone(), value.clone()),
                None => Operation::Delete(key.clone()),
            })
            .collect();
        let batch = Batch {
            sequence: next_sequence,
            operations,
        };
        self.wal.append(&batch)?;
        self.stats.wal_bytes_written = self.wal.bytes_written();
        apply_batch(&mut self.memtable, &batch);
        self.sequence = next_sequence;
        Ok(next_sequence)
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut active = self
            .active_snapshots
            .lock()
            .expect("snapshot registry poisoned");
        *active.entry(self.sequence).or_default() += 1;
        Snapshot {
            sequence: self.sequence,
            active: Arc::clone(&self.active_snapshots),
        }
    }

    pub fn get(&mut self, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let sequence = self.sequence;
        self.get_at(sequence, key)
    }

    pub fn get_snapshot(&mut self, snapshot: &Snapshot, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
        self.validate_snapshot(snapshot)?;
        self.get_at(snapshot.sequence, key)
    }

    /// Return visible rows in bytewise key order within `[start_inclusive, end_exclusive)`.
    pub fn scan(
        &mut self,
        snapshot: &Snapshot,
        start_inclusive: Option<&[u8]>,
        end_exclusive: Option<&[u8]>,
    ) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.validate_snapshot(snapshot)?;
        if matches!((start_inclusive, end_exclusive), (Some(start), Some(end)) if start >= end) {
            return Ok(Vec::new());
        }
        let mut keys = BTreeSet::new();
        for key in self.memtable.keys() {
            keys.insert(key.clone());
        }
        for (_, run) in &self.runs {
            self.stats.scan_run_reads += 1;
            for record in run.records() {
                self.stats.records_examined += 1;
                keys.insert(record.key.clone());
            }
        }
        let mut output = Vec::new();
        for key in keys {
            if start_inclusive.is_some_and(|start| key.as_slice() < start)
                || end_exclusive.is_some_and(|end| key.as_slice() >= end)
            {
                continue;
            }
            if let Some(value) = self.get_at(snapshot.sequence, &key)? {
                output.push((key, value));
            }
        }
        Ok(output)
    }

    /// Flush the current memtable. Injected errors model a process stop at a publication boundary.
    pub fn flush_with_crash(&mut self, crash: Option<CrashPoint>) -> io::Result<()> {
        if self.memtable.is_empty() {
            return Ok(());
        }
        let records: Vec<Record> = self
            .memtable
            .values()
            .flat_map(|versions| versions.iter().cloned())
            .collect();
        let id = self.manifest.next_run_id;
        let name = format!("run-{id:020}.sst");
        let temp_name = format!("run-{id:020}.sst.tmp");
        let temp_path = self.directory.join(&temp_name);
        let final_path = self.directory.join(&name);

        let run = Run::create(&temp_path, &records)?;
        let file = OpenOptions::new().read(true).open(&temp_path)?;
        file.sync_all()?;
        self.stats.run_bytes_written += file.metadata()?.len();
        self.maybe_crash(crash, CrashPoint::AfterRunFileSync)?;

        fs::rename(&temp_path, &final_path)?;
        sync_directory(&self.directory)?;
        self.maybe_crash(crash, CrashPoint::AfterRunRename)?;

        let mut next_manifest = self.manifest.clone();
        next_manifest.runs.push(name.clone());
        next_manifest.checkpoint_sequence = self.sequence;
        next_manifest.next_run_id = id + 1;
        self.publish_manifest(&next_manifest, crash)?;

        self.manifest = next_manifest;
        self.runs.push((name, run));
        self.memtable.clear();
        Ok(())
    }

    /// Merge the first two immutable runs and keep every version visible to the oldest snapshot.
    pub fn compact_two_runs(&mut self) -> io::Result<bool> {
        if self.runs.len() < 2 {
            return Ok(false);
        }
        let oldest_snapshot = self
            .active_snapshots
            .lock()
            .map_err(|_| invalid_data("snapshot registry poisoned"))?
            .keys()
            .next()
            .copied()
            .unwrap_or(self.sequence);
        let mut by_key: BTreeMap<Vec<u8>, Vec<Record>> = BTreeMap::new();
        for (_, run) in self.runs.iter().take(2) {
            for record in run.records() {
                by_key
                    .entry(record.key.clone())
                    .or_default()
                    .push(record.clone());
            }
        }
        let mut retained = Vec::new();
        for versions in by_key.values_mut() {
            versions.sort_by_key(|record| std::cmp::Reverse(record.sequence));
            let mut kept_baseline = false;
            for record in versions.iter() {
                if record.sequence > oldest_snapshot {
                    retained.push(record.clone());
                } else if !kept_baseline {
                    retained.push(record.clone());
                    kept_baseline = true;
                }
            }
        }

        let id = self.manifest.next_run_id;
        let name = format!("run-{id:020}.sst");
        let temp_name = format!("run-{id:020}.sst.tmp");
        let temp_path = self.directory.join(&temp_name);
        let final_path = self.directory.join(&name);
        let merged = Run::create(&temp_path, &retained)?;
        let file = OpenOptions::new().read(true).open(&temp_path)?;
        file.sync_all()?;
        self.stats.run_bytes_written += file.metadata()?.len();
        fs::rename(&temp_path, &final_path)?;
        sync_directory(&self.directory)?;

        let old_names: Vec<String> = self
            .runs
            .iter()
            .take(2)
            .map(|(name, _)| name.clone())
            .collect();
        let mut next_manifest = self.manifest.clone();
        next_manifest.runs.drain(0..2);
        next_manifest.runs.push(name.clone());
        next_manifest.next_run_id = id + 1;
        self.publish_manifest(&next_manifest, None)?;

        self.manifest = next_manifest;
        self.runs.drain(0..2);
        self.runs.push((name, merged));
        for old_name in old_names {
            fs::remove_file(self.directory.join(old_name))?;
        }
        sync_directory(&self.directory)?;
        Ok(true)
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn latest_sequence(&self) -> u64 {
        self.sequence
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn get_at(&mut self, sequence: u64, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let mut newest: Option<Record> = self.memtable.get(key).and_then(|versions| {
            versions
                .iter()
                .filter(|r| r.sequence <= sequence)
                .max_by_key(|r| r.sequence)
                .cloned()
        });
        for (_, run) in &self.runs {
            self.stats.point_run_reads += 1;
            if let Some(record) = run.get_at(key, sequence) {
                self.stats.records_examined += 1;
                if newest
                    .as_ref()
                    .is_none_or(|current| record.sequence > current.sequence)
                {
                    newest = Some(record);
                }
            }
        }
        Ok(newest.and_then(|record| record.value))
    }

    fn validate_snapshot(&self, snapshot: &Snapshot) -> io::Result<()> {
        if !Arc::ptr_eq(&self.active_snapshots, &snapshot.active) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "snapshot belongs to a different store",
            ));
        }
        Ok(())
    }

    fn maybe_crash(&self, requested: Option<CrashPoint>, boundary: CrashPoint) -> io::Result<()> {
        if requested == Some(boundary) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                format!("deterministic crash injection at {boundary:?}"),
            ))
        } else {
            Ok(())
        }
    }

    fn publish_manifest(
        &mut self,
        manifest: &Manifest,
        crash: Option<CrashPoint>,
    ) -> io::Result<()> {
        let bytes = encode_manifest(manifest)?;
        let temp = self.directory.join(MANIFEST_TEMP_NAME);
        let mut file = File::create(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        self.stats.manifest_bytes_written += bytes.len() as u64;
        self.maybe_crash(crash, CrashPoint::AfterManifestFileSync)?;
        fs::rename(&temp, self.directory.join(MANIFEST_NAME))?;
        self.maybe_crash(crash, CrashPoint::AfterManifestRename)?;
        sync_directory(&self.directory)?;
        Ok(())
    }
}

fn apply_batch(memtable: &mut BTreeMap<Vec<u8>, Vec<Record>>, batch: &Batch) {
    for operation in &batch.operations {
        let (key, value) = match operation {
            Operation::Put(key, value) => (key, Some(value.clone())),
            Operation::Delete(key) => (key, None),
        };
        memtable.entry(key.clone()).or_default().push(Record {
            sequence: batch.sequence,
            key: key.clone(),
            value,
        });
    }
}

fn publish_initial_manifest(directory: &Path, manifest: &Manifest) -> io::Result<()> {
    let bytes = encode_manifest(manifest)?;
    let mut file = File::create(directory.join(MANIFEST_TEMP_NAME))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(
        directory.join(MANIFEST_TEMP_NAME),
        directory.join(MANIFEST_NAME),
    )?;
    sync_directory(directory)
}

fn encode_manifest(manifest: &Manifest) -> io::Result<Vec<u8>> {
    let count = u32::try_from(manifest.runs.len())
        .map_err(|_| invalid_data("too many runs in manifest"))?;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MANIFEST_MAGIC);
    bytes.extend_from_slice(&manifest.checkpoint_sequence.to_le_bytes());
    bytes.extend_from_slice(&manifest.next_run_id.to_le_bytes());
    bytes.extend_from_slice(&count.to_le_bytes());
    for name in &manifest.runs {
        let len = u16::try_from(name.len()).map_err(|_| invalid_data("run name too long"))?;
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
    }
    let checksum = crc32(&bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    Ok(bytes)
}

fn read_manifest(path: &Path) -> io::Result<Manifest> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((MAX_MANIFEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_MANIFEST_BYTES || bytes.len() < 8 + 8 + 8 + 4 + 4 {
        return Err(invalid_data("invalid manifest length"));
    }
    let payload_len = bytes.len() - 4;
    let stored_checksum = u32::from_le_bytes(bytes[payload_len..].try_into().unwrap());
    if crc32(&bytes[..payload_len]) != stored_checksum {
        return Err(invalid_data("manifest checksum mismatch"));
    }
    if &bytes[..8] != MANIFEST_MAGIC {
        return Err(invalid_data("unsupported manifest format"));
    }
    let mut cursor = 8;
    let checkpoint_sequence = take_u64(&bytes, &mut cursor)?;
    let next_run_id = take_u64(&bytes, &mut cursor)?;
    let count = take_u32(&bytes, &mut cursor)? as usize;
    if count > (MAX_MANIFEST_BYTES / 4) {
        return Err(invalid_data("manifest run count is unreasonable"));
    }
    let mut runs = Vec::with_capacity(count);
    for _ in 0..count {
        let len = take_u16(&bytes, &mut cursor)? as usize;
        let end = cursor
            .checked_add(len)
            .filter(|end| *end <= payload_len)
            .ok_or_else(|| invalid_data("truncated manifest run name"))?;
        let name = std::str::from_utf8(&bytes[cursor..end])
            .map_err(|_| invalid_data("manifest run name is not UTF-8"))?
            .to_owned();
        validate_run_name(&name)?;
        runs.push(name);
        cursor = end;
    }
    if cursor != payload_len || next_run_id == 0 {
        return Err(invalid_data("invalid manifest trailing bytes or run id"));
    }
    Ok(Manifest {
        checkpoint_sequence,
        next_run_id,
        runs,
    })
}

fn validate_run_name(name: &str) -> io::Result<()> {
    let valid = name.starts_with("run-")
        && name.ends_with(".sst")
        && !name.contains('/')
        && !name.contains('\\');
    if valid {
        Ok(())
    } else {
        Err(invalid_data("unsafe run name in manifest"))
    }
}

fn take_u16(bytes: &[u8], cursor: &mut usize) -> io::Result<u16> {
    take_array::<2>(bytes, cursor).map(u16::from_le_bytes)
}

fn take_u32(bytes: &[u8], cursor: &mut usize) -> io::Result<u32> {
    take_array::<4>(bytes, cursor).map(u32::from_le_bytes)
}

fn take_u64(bytes: &[u8], cursor: &mut usize) -> io::Result<u64> {
    take_array::<8>(bytes, cursor).map(u64::from_le_bytes)
}

fn take_array<const N: usize>(bytes: &[u8], cursor: &mut usize) -> io::Result<[u8; N]> {
    let end = cursor
        .checked_add(N)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| invalid_data("truncated manifest"))?;
    let value = bytes[*cursor..end].try_into().unwrap();
    *cursor = end;
    Ok(value)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn sync_parent(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0_u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}
