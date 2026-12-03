use crate::protocol::{digest_bytes, SnapshotChunk, SnapshotManifest};
use fs2::FileExt;
use sha2::{Digest, Sha256};
use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const MANIFEST_FILE: &str = "manifest.json";
const PROGRESS_FILE: &str = "progress.json";
const SNAPSHOT_FILE: &str = "snapshot.bin";
const MAX_MANIFEST_BYTES: u64 = 70 * 1024 * 1024;

#[derive(Debug)]
pub struct ReceiverError(String);

impl ReceiverError {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ReceiverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for ReceiverError {}

impl From<std::io::Error> for ReceiverError {
    fn from(value: std::io::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<serde_json::Error> for ReceiverError {
    fn from(value: serde_json::Error) -> Self {
        Self(value.to_string())
    }
}

type Result<T> = std::result::Result<T, ReceiverError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    AlreadyInstalled,
}

/// A receiver whose staging and publication data all live below one filesystem root.
/// Every mutating operation is serialized across threads and processes with an advisory lock.
pub struct SnapshotReceiver {
    root: PathBuf,
}

impl SnapshotReceiver {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        ensure_real_directory(&root)?;
        for name in ["staging", "quarantine", "published"] {
            let path = root.join(name);
            fs::create_dir_all(&path)?;
            ensure_real_directory(&path)?;
        }
        sync_dir(&root)?;
        Ok(Self { root })
    }

    /// Start or recover a transfer. Returns true if a durable stage already existed.
    pub fn begin(&self, manifest: &SnapshotManifest) -> Result<bool> {
        manifest.validate().map_err(ReceiverError::invalid)?;
        self.with_lock(|| {
            self.reconcile_current()?;
            self.reject_if_stale(manifest)?;
            let stage = self.stage_path(&manifest.snapshot_id);
            if exists_nofollow(&stage)? {
                if let Err(error) = ensure_real_directory(&stage) {
                    self.quarantine_stage(&stage, "unsafe-stage-path")?;
                    return Err(error);
                }
                let manifest_path = stage.join(MANIFEST_FILE);
                if !exists_nofollow(&manifest_path)? {
                    // A crash before the manifest's atomic rename leaves no acknowledged state.
                    self.quarantine_stage(&stage, "incomplete-initialization")?;
                } else {
                    let existing = match read_manifest(&manifest_path) {
                        Ok(existing) => existing,
                        Err(error) => {
                            self.quarantine_stage(&stage, "invalid-manifest")?;
                            return Err(error);
                        }
                    };
                    if existing != *manifest {
                        self.quarantine_stage(&stage, "manifest-conflict")?;
                        return Err(ReceiverError::invalid(
                            "staged snapshot ID is already bound to a different manifest",
                        ));
                    }
                    self.recover_stage(manifest, &stage)?;
                    return Ok(true);
                }
            }

            fs::create_dir(&stage)?;
            sync_dir(&self.root.join("staging"))?;
            atomic_write(&stage, MANIFEST_FILE, &serde_json::to_vec(manifest)?)?;
            self.write_progress(&stage, &[])?;
            sync_dir(&self.root.join("staging"))?;
            Ok(false)
        })
    }

    /// Persist one chunk. Exact duplicates are idempotent; a conflicting duplicate quarantines
    /// the session so the receiver never assembles ambiguous bytes.
    pub fn receive_chunk(&self, chunk: &SnapshotChunk) -> Result<bool> {
        validate_snapshot_id(&chunk.snapshot_id)?;
        self.with_lock(|| {
            let stage = self.stage_path(&chunk.snapshot_id);
            if let Err(error) = ensure_real_directory(&stage) {
                self.quarantine_stage(&stage, "unsafe-stage-path")?;
                return Err(error);
            }
            let manifest = match read_manifest(&stage.join(MANIFEST_FILE)) {
                Ok(manifest) => manifest,
                Err(error) => {
                    self.quarantine_stage(&stage, "invalid-manifest")?;
                    return Err(error);
                }
            };
            if manifest.snapshot_id != chunk.snapshot_id {
                self.quarantine_stage(&stage, "directory-manifest-mismatch")?;
                return Err(ReceiverError::invalid(
                    "stage directory and manifest disagree",
                ));
            }
            if let Err(error) = self.reject_if_stale(&manifest) {
                self.remove_stage(&stage)?;
                return Err(error);
            }
            if let Err(error) = manifest.verify_chunk(chunk) {
                return Err(ReceiverError::invalid(error.to_string()));
            }
            let path = chunk_path(&stage, chunk.sequence);
            if path.exists() {
                if !is_regular_file(&path)? {
                    self.quarantine_stage(&stage, "unsafe-chunk-path")?;
                    return Err(ReceiverError::invalid("staged chunk is not a regular file"));
                }
                let existing = fs::read(&path)?;
                if existing == chunk.bytes {
                    return Ok(false);
                }
                self.quarantine_stage(&stage, "conflicting-duplicate")?;
                return Err(ReceiverError::invalid(format!(
                    "conflicting duplicate for chunk {} quarantined",
                    chunk.sequence
                )));
            }

            let temp = unique_temp_path(&stage, "chunk");
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            if let Err(error) = file.write_all(&chunk.bytes).and_then(|_| file.sync_all()) {
                let _ = fs::remove_file(&temp);
                return Err(error.into());
            }
            fs::rename(&temp, &path)?;
            sync_dir(&stage)?;
            self.append_progress(&stage, chunk.sequence)?;
            Ok(true)
        })
    }

    /// Atomically publish a complete staged snapshot. The `current` pointer rename is the
    /// commit point; all files and the containing snapshot directory are durable before it.
    pub fn install(&self, snapshot_id: &str) -> Result<InstallOutcome> {
        validate_snapshot_id(snapshot_id)?;
        self.with_lock(|| {
            self.reconcile_current()?;
            if self.read_current_id()?.as_deref() == Some(snapshot_id) {
                let dir = self.root.join("published").join(snapshot_id);
                let manifest = read_manifest(&dir.join(MANIFEST_FILE))?;
                self.verify_published(&dir, &manifest)?;
                return Ok(InstallOutcome::AlreadyInstalled);
            }
            let stage = self.stage_path(snapshot_id);
            if let Err(error) = ensure_real_directory(&stage) {
                self.quarantine_stage(&stage, "unsafe-stage-path")?;
                return Err(error);
            }
            let manifest = match read_manifest(&stage.join(MANIFEST_FILE)) {
                Ok(manifest) => manifest,
                Err(error) => {
                    self.quarantine_stage(&stage, "invalid-manifest")?;
                    return Err(error);
                }
            };
            if manifest.snapshot_id != snapshot_id {
                self.quarantine_stage(&stage, "directory-manifest-mismatch")?;
                return Err(ReceiverError::invalid(
                    "stage directory and manifest disagree",
                ));
            }
            self.recover_stage(&manifest, &stage)?;
            let received = self.scan_received(&manifest, &stage)?;
            if received.len() as u64 != manifest.chunk_count {
                return Err(ReceiverError::invalid(format!(
                    "snapshot is incomplete: received {} of {} chunks",
                    received.len(),
                    manifest.chunk_count
                )));
            }
            if self.is_current(&manifest)? {
                self.remove_stage(&stage)?;
                return Ok(InstallOutcome::AlreadyInstalled);
            }
            if self.reject_if_stale(&manifest).is_err() {
                self.remove_stage(&stage)?;
                return Err(ReceiverError::invalid(
                    "snapshot became stale before publication",
                ));
            }

            let published = self.root.join("published");
            let final_dir = published.join(&manifest.snapshot_id);
            if final_dir.exists() {
                if self.verify_published(&final_dir, &manifest).is_err() {
                    self.quarantine_path(&final_dir, "invalid-published")?;
                } else {
                    self.publish_pointer(&manifest.snapshot_id)?;
                    self.remove_stage(&stage)?;
                    self.cleanup_stale_stages(&manifest)?;
                    self.cleanup_published(&manifest.snapshot_id)?;
                    return Ok(InstallOutcome::Installed);
                }
            }

            let candidate = unique_temp_path(&published, "candidate");
            fs::create_dir(&candidate)?;
            if let Err(error) = self.assemble_candidate(&manifest, &stage, &candidate) {
                self.quarantine_path(&candidate, "invalid-candidate")?;
                self.quarantine_stage(&stage, "invalid-snapshot")?;
                return Err(error);
            }
            fs::rename(&candidate, &final_dir)?;
            sync_dir(&published)?;

            // Recheck while holding the publication lock. This protects installations from
            // stale terms even when another process received this snapshot concurrently.
            self.reject_if_stale(&manifest)?;
            self.publish_pointer(&manifest.snapshot_id)?;
            self.remove_stage(&stage)?;
            self.cleanup_stale_stages(&manifest)?;
            self.cleanup_published(&manifest.snapshot_id)?;
            Ok(InstallOutcome::Installed)
        })
    }

    pub fn has_chunk(&self, snapshot_id: &str, sequence: u64) -> Result<bool> {
        validate_snapshot_id(snapshot_id)?;
        self.with_lock(|| {
            let stage = self.stage_path(snapshot_id);
            if !exists_nofollow(&stage)? {
                return Ok(false);
            }
            ensure_real_directory(&stage)?;
            let manifest = read_manifest(&stage.join(MANIFEST_FILE))?;
            if sequence >= manifest.chunk_count {
                return Ok(false);
            }
            let path = chunk_path(&stage, sequence);
            if !is_regular_file(&path)? {
                return Ok(false);
            }
            let data = fs::read(path)?;
            Ok(
                digest_bytes(&data) == manifest.chunk_hashes[sequence as usize]
                    && data.len() == manifest.expected_chunk_len(sequence),
            )
        })
    }

    pub fn received_count(&self, snapshot_id: &str) -> Result<u64> {
        validate_snapshot_id(snapshot_id)?;
        self.with_lock(|| {
            let stage = self.stage_path(snapshot_id);
            if !exists_nofollow(&stage)? {
                return Ok(0);
            }
            ensure_real_directory(&stage)?;
            let manifest = read_manifest(&stage.join(MANIFEST_FILE))?;
            Ok(self.scan_received(&manifest, &stage)?.len() as u64)
        })
    }

    /// Return the installed snapshot's index, term and digest after verifying its durable bytes.
    pub fn installed_status(&self) -> Result<Option<(u64, u64, String)>> {
        self.with_lock(|| {
            self.reconcile_current()?;
            let Some(id) = self.read_current_id()? else {
                return Ok(None);
            };
            let dir = self.root.join("published").join(id);
            let manifest = read_manifest(&dir.join(MANIFEST_FILE))?;
            self.verify_published(&dir, &manifest)?;
            Ok(Some((
                manifest.last_included_index,
                manifest.last_included_term,
                manifest.digest,
            )))
        })
    }

    fn with_lock<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let lock_path = self.root.join("receiver.lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.lock_exclusive()?;
        let result = f();
        let unlock_result = FileExt::unlock(&lock);
        match (result, unlock_result) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error.into()),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    fn stage_path(&self, id: &str) -> PathBuf {
        self.root.join("staging").join(id)
    }

    fn reject_if_stale(&self, incoming: &SnapshotManifest) -> Result<()> {
        let Some(current_id) = self.read_current_id()? else {
            return Ok(());
        };
        let (current_index, current_term) = parse_snapshot_id(&current_id)?;
        if incoming.snapshot_id == current_id {
            return Ok(());
        }
        if incoming.last_included_term < current_term
            || incoming.last_included_index <= current_index
        {
            return Err(ReceiverError::invalid(format!(
                "stale snapshot (incoming term/index {}/{}, installed {}/{})",
                incoming.last_included_term,
                incoming.last_included_index,
                current_term,
                current_index
            )));
        }
        Ok(())
    }

    fn is_current(&self, manifest: &SnapshotManifest) -> Result<bool> {
        let Some(id) = self.read_current_id()? else {
            return Ok(false);
        };
        if id != manifest.snapshot_id {
            return Ok(false);
        }
        let dir = self.root.join("published").join(id);
        let current = read_manifest(&dir.join(MANIFEST_FILE))?;
        self.verify_published(&dir, &current)?;
        Ok(current.digest == manifest.digest)
    }

    fn recover_stage(&self, manifest: &SnapshotManifest, stage: &Path) -> Result<()> {
        if let Err(error) = manifest.validate() {
            self.quarantine_stage(stage, "invalid-manifest")?;
            return Err(ReceiverError::invalid(error));
        }
        let actual = read_manifest(&stage.join(MANIFEST_FILE))?;
        if actual != *manifest {
            self.quarantine_stage(stage, "manifest-changed")?;
            return Err(ReceiverError::invalid(
                "staged manifest changed during recovery",
            ));
        }
        let received = match self.scan_received(manifest, stage) {
            Ok(received) => received,
            Err(error) => {
                self.quarantine_stage(stage, "corrupt-stage")?;
                return Err(error);
            }
        };
        // A checkpoint is only a hint. Rebuild it from fsynced chunk files on every recovery.
        self.write_progress(stage, &received)?;
        Ok(())
    }

    fn scan_received(&self, manifest: &SnapshotManifest, stage: &Path) -> Result<Vec<u64>> {
        let mut received = Vec::new();
        for entry in fs::read_dir(stage)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return Err(ReceiverError::invalid(
                    "stage contains a non-UTF-8 filename",
                ));
            };
            if name == MANIFEST_FILE || name == PROGRESS_FILE {
                if !is_regular_file(&entry.path())? {
                    return Err(ReceiverError::invalid(format!(
                        "unsafe stage metadata: {name}"
                    )));
                }
                continue;
            }
            if name.starts_with("chunk-") && name.ends_with(".bin") {
                let middle = &name[6..name.len() - 4];
                let sequence = middle.parse::<u64>().map_err(|_| {
                    ReceiverError::invalid(format!("invalid chunk filename: {name}"))
                })?;
                if sequence >= manifest.chunk_count || !is_regular_file(&entry.path())? {
                    return Err(ReceiverError::invalid(format!(
                        "invalid staged chunk: {name}"
                    )));
                }
                let bytes = fs::read(entry.path())?;
                if bytes.len() != manifest.expected_chunk_len(sequence)
                    || digest_bytes(&bytes) != manifest.chunk_hashes[sequence as usize]
                {
                    return Err(ReceiverError::invalid(format!(
                        "staged chunk {sequence} failed integrity validation"
                    )));
                }
                received.push(sequence);
            } else if name.contains(".tmp-") || name.starts_with("chunk-") {
                // Interrupted writes have never been acknowledged. They are safe to discard.
                if is_regular_file(&entry.path())? {
                    fs::remove_file(entry.path())?;
                } else {
                    return Err(ReceiverError::invalid(format!(
                        "unsafe temporary file: {name}"
                    )));
                }
            } else {
                return Err(ReceiverError::invalid(format!(
                    "unexpected staged entry: {name}"
                )));
            }
        }
        received.sort_unstable();
        Ok(received)
    }

    fn write_progress(&self, stage: &Path, received: &[u64]) -> Result<()> {
        let mut log = Vec::with_capacity(std::mem::size_of_val(received));
        for sequence in received {
            log.extend_from_slice(&sequence.to_le_bytes());
        }
        atomic_write(stage, PROGRESS_FILE, &log)?;
        Ok(())
    }

    fn append_progress(&self, stage: &Path, sequence: u64) -> Result<()> {
        let path = stage.join(PROGRESS_FILE);
        if !is_regular_file(&path)? {
            self.quarantine_stage(stage, "invalid-progress-log")?;
            return Err(ReceiverError::invalid(
                "progress checkpoint is not a regular file",
            ));
        }
        let mut file = OpenOptions::new().append(true).open(path)?;
        file.write_all(&sequence.to_le_bytes())?;
        file.sync_all()?;
        Ok(())
    }

    fn assemble_candidate(
        &self,
        manifest: &SnapshotManifest,
        stage: &Path,
        candidate: &Path,
    ) -> Result<()> {
        atomic_write(candidate, MANIFEST_FILE, &serde_json::to_vec(manifest)?)?;
        let payload_path = candidate.join(SNAPSHOT_FILE);
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&payload_path)?;
        let mut whole = Sha256::new();
        let mut written = 0u64;
        for sequence in 0..manifest.chunk_count {
            let path = chunk_path(stage, sequence);
            let mut input = File::open(path)?;
            let mut chunk = Vec::with_capacity(manifest.expected_chunk_len(sequence));
            input.read_to_end(&mut chunk)?;
            if chunk.len() != manifest.expected_chunk_len(sequence)
                || digest_bytes(&chunk) != manifest.chunk_hashes[sequence as usize]
            {
                return Err(ReceiverError::invalid(format!(
                    "chunk {sequence} changed during install"
                )));
            }
            written = written
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| ReceiverError::invalid("snapshot size overflow"))?;
            whole.update(&chunk);
            output.write_all(&chunk)?;
        }
        if written != manifest.total_size || hex_digest(&whole.finalize()) != manifest.digest {
            return Err(ReceiverError::invalid(
                "whole-snapshot digest or length mismatch",
            ));
        }
        output.sync_all()?;
        sync_dir(candidate)?;
        Ok(())
    }

    fn verify_published(&self, dir: &Path, expected: &SnapshotManifest) -> Result<()> {
        ensure_real_directory(dir)?;
        let actual = read_manifest(&dir.join(MANIFEST_FILE))?;
        if actual != *expected {
            return Err(ReceiverError::invalid(
                "published manifest does not match pointer",
            ));
        }
        let payload_path = dir.join(SNAPSHOT_FILE);
        if !is_regular_file(&payload_path)? {
            return Err(ReceiverError::invalid(
                "published snapshot payload is not a regular file",
            ));
        }
        let metadata = fs::metadata(&payload_path)?;
        if metadata.len() != expected.total_size {
            return Err(ReceiverError::invalid("published snapshot length mismatch"));
        }
        let mut file = File::open(payload_path)?;
        let mut hasher = Sha256::new();
        let mut chunk_buffer = vec![0u8; expected.chunk_size as usize];
        for sequence in 0..expected.chunk_count {
            let length = expected.expected_chunk_len(sequence);
            file.read_exact(&mut chunk_buffer[..length])?;
            let chunk = &chunk_buffer[..length];
            if digest_bytes(chunk) != expected.chunk_hashes[sequence as usize] {
                return Err(ReceiverError::invalid(format!(
                    "published chunk {sequence} digest mismatch"
                )));
            }
            hasher.update(chunk);
        }
        let mut trailing = [0u8; 1];
        if file.read(&mut trailing)? != 0 {
            return Err(ReceiverError::invalid(
                "published snapshot has trailing bytes",
            ));
        }
        if hex_digest(&hasher.finalize()) != expected.digest {
            return Err(ReceiverError::invalid("published snapshot digest mismatch"));
        }
        Ok(())
    }

    fn read_current_id(&self) -> Result<Option<String>> {
        let path = self.root.join("current");
        if !exists_nofollow(&path)? {
            return Ok(None);
        }
        if !is_regular_file(&path)? {
            return Err(ReceiverError::invalid(
                "current pointer is not a regular file",
            ));
        }
        let contents = fs::read_to_string(path)?;
        let id = contents.trim_end_matches('\n');
        validate_snapshot_id(id).map_err(|_| {
            ReceiverError::invalid("current pointer contains an invalid snapshot ID")
        })?;
        Ok(Some(id.to_owned()))
    }

    fn publish_pointer(&self, id: &str) -> Result<()> {
        let temp = unique_temp_path(&self.root, "current");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(format!("{id}\n").as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, self.root.join("current"))?;
        sync_dir(&self.root)?;
        Ok(())
    }

    fn reconcile_current(&self) -> Result<()> {
        if let Some(id) = self.read_current_id()? {
            let dir = self.root.join("published").join(&id);
            let validation = (|| {
                let manifest = read_manifest(&dir.join(MANIFEST_FILE))?;
                if manifest.snapshot_id != id {
                    return Err(ReceiverError::invalid(
                        "current pointer and published manifest disagree",
                    ));
                }
                self.verify_published(&dir, &manifest)
            })();
            if let Err(error) = validation {
                self.quarantine_path(&dir, "invalid-current")?;
                let pointer = self.root.join("current");
                if is_regular_file(&pointer)? {
                    fs::remove_file(pointer)?;
                    sync_dir(&self.root)?;
                }
                return Err(error);
            }
            self.remove_stage(&self.stage_path(&id))?;
        }
        Ok(())
    }

    fn cleanup_stale_stages(&self, installed: &SnapshotManifest) -> Result<()> {
        let staging = self.root.join("staging");
        for entry in fs::read_dir(&staging)? {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_dir() {
                self.quarantine_path(&path, "invalid-stage-entry")?;
                continue;
            }
            let stage_manifest = match read_manifest(&path.join(MANIFEST_FILE)) {
                Ok(manifest) => manifest,
                Err(_) => {
                    self.quarantine_path(&path, "invalid-stage-manifest")?;
                    continue;
                }
            };
            if stage_manifest.snapshot_id == installed.snapshot_id
                || stage_manifest.last_included_term < installed.last_included_term
                || stage_manifest.last_included_index <= installed.last_included_index
            {
                self.remove_stage(&path)?;
            }
        }
        sync_dir(&staging)?;
        Ok(())
    }

    fn cleanup_published(&self, current_id: &str) -> Result<()> {
        let published = self.root.join("published");
        let mut dirs = Vec::new();
        for entry in fs::read_dir(&published)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("candidate-") {
                self.quarantine_path(&path, "orphan-candidate")?;
                continue;
            }
            if !entry.file_type()?.is_dir() {
                self.quarantine_path(&path, "invalid-published-entry")?;
                continue;
            }
            let id = name;
            if id == current_id {
                continue;
            }
            let manifest = match read_manifest(&path.join(MANIFEST_FILE)) {
                Ok(manifest)
                    if manifest.snapshot_id == id
                        && self.verify_published(&path, &manifest).is_ok() =>
                {
                    manifest
                }
                _ => {
                    self.quarantine_path(&path, "invalid-published")?;
                    continue;
                }
            };
            let keep = manifest.last_included_index;
            dirs.push((keep, path));
        }
        dirs.sort_by_key(|(index, _)| std::cmp::Reverse(*index));
        for (_, path) in dirs.into_iter().skip(1) {
            fs::remove_dir_all(path)?;
        }
        sync_dir(&published)?;
        Ok(())
    }

    fn remove_stage(&self, stage: &Path) -> Result<()> {
        if let Ok(metadata) = fs::symlink_metadata(stage) {
            if metadata.file_type().is_dir() {
                fs::remove_dir_all(stage)?;
            } else {
                fs::remove_file(stage)?;
            }
            sync_dir(&self.root.join("staging"))?;
        }
        Ok(())
    }

    fn quarantine_stage(&self, stage: &Path, reason: &str) -> Result<()> {
        if exists_nofollow(stage)? {
            self.quarantine_path(stage, reason)?;
            sync_dir(&self.root.join("staging"))?;
        }
        Ok(())
    }

    fn quarantine_path(&self, path: &Path, reason: &str) -> Result<()> {
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        let quarantine = self.root.join("quarantine");
        let leaf = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("invalid");
        let destination = unique_temp_path(&quarantine, &format!("{leaf}-{reason}"));
        fs::rename(path, &destination)?;
        sync_dir(&quarantine)?;
        if let Some(parent) = path.parent() {
            sync_dir(parent)?;
        }
        Ok(())
    }
}

fn read_manifest(path: &Path) -> Result<SnapshotManifest> {
    if !is_regular_file(path)? {
        return Err(ReceiverError::invalid(
            "snapshot manifest is not a regular file",
        ));
    }
    if fs::metadata(path)?.len() > MAX_MANIFEST_BYTES {
        return Err(ReceiverError::invalid(
            "snapshot manifest exceeds size limit",
        ));
    }
    let manifest: SnapshotManifest = serde_json::from_slice(&fs::read(path)?)?;
    manifest.validate().map_err(ReceiverError::invalid)?;
    Ok(manifest)
}

fn chunk_path(stage: &Path, sequence: u64) -> PathBuf {
    stage.join(format!("chunk-{sequence:020}.bin"))
}

fn validate_snapshot_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 128
        || id == "."
        || id == ".."
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ReceiverError::invalid("invalid snapshot ID"));
    }
    parse_snapshot_id(id)?;
    Ok(())
}

fn parse_snapshot_id(id: &str) -> Result<(u64, u64)> {
    let mut parts = id.splitn(3, '-');
    let index_text = parts.next().unwrap_or_default();
    let term_text = parts.next().unwrap_or_default();
    let digest = parts.next().unwrap_or_default();
    let index = index_text
        .parse::<u64>()
        .map_err(|_| ReceiverError::invalid("invalid snapshot ID index"))?;
    let term = term_text
        .parse::<u64>()
        .map_err(|_| ReceiverError::invalid("invalid snapshot ID term"))?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || format!("{index}-{term}-{digest}") != id
    {
        return Err(ReceiverError::invalid("invalid snapshot ID digest"));
    }
    Ok((index, term))
}

fn exists_nofollow(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn unique_temp_path(parent: &Path, prefix: &str) -> PathBuf {
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    parent.join(format!("{prefix}.tmp-{}-{sequence}", std::process::id()))
}

fn atomic_write(parent: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let path = parent.join(name);
    let temp = unique_temp_path(parent, name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    fs::rename(&temp, &path)?;
    sync_dir(parent)?;
    Ok(())
}

fn ensure_real_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_dir() {
        return Err(ReceiverError::invalid(format!(
            "{} is not a real directory",
            path.display()
        )));
    }
    Ok(())
}

fn is_regular_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.file_type().is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

fn hex_digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(HEX[(byte >> 4) as usize] as char);
        result.push(HEX[(byte & 0x0f) as usize] as char);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::chunks_from_bytes;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "raft-snapshot-installer-test-{}-{}",
                std::process::id(),
                TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn out_of_order_duplicates_recover_and_publish_atomically() {
        let temp = TempRoot::new();
        let receiver = SnapshotReceiver::open(&temp.0).unwrap();
        let payload = b"durable snapshots must survive interrupted transfer";
        let (manifest, chunks) = chunks_from_bytes(payload, 12, 3, 8).unwrap();
        assert!(!receiver.begin(&manifest).unwrap());
        assert!(receiver.receive_chunk(&chunks[2]).unwrap());
        assert!(!receiver.receive_chunk(&chunks[2]).unwrap());
        drop(receiver);

        let receiver = SnapshotReceiver::open(&temp.0).unwrap();
        assert!(receiver.begin(&manifest).unwrap());
        for chunk in chunks.iter().rev() {
            receiver.receive_chunk(chunk).unwrap();
        }
        assert_eq!(
            receiver.install(&manifest.snapshot_id).unwrap(),
            InstallOutcome::Installed
        );
        assert_eq!(
            receiver.install(&manifest.snapshot_id).unwrap(),
            InstallOutcome::AlreadyInstalled
        );
        assert_eq!(
            receiver.installed_status().unwrap(),
            Some((12, 3, manifest.digest))
        );
        assert!(!temp.0.join("staging").join(&manifest.snapshot_id).exists());
    }

    #[test]
    fn older_index_or_term_cannot_replace_current_snapshot() {
        let temp = TempRoot::new();
        let receiver = SnapshotReceiver::open(&temp.0).unwrap();
        let (current, current_chunks) = chunks_from_bytes(b"current", 20, 5, 4).unwrap();
        receiver.begin(&current).unwrap();
        for chunk in current_chunks {
            receiver.receive_chunk(&chunk).unwrap();
        }
        receiver.install(&current.snapshot_id).unwrap();

        let (older, _) = chunks_from_bytes(b"older", 19, 9, 4).unwrap();
        assert!(receiver
            .begin(&older)
            .unwrap_err()
            .to_string()
            .contains("stale"));
        let (old_term, _) = chunks_from_bytes(b"old term", 21, 4, 4).unwrap();
        assert!(receiver
            .begin(&old_term)
            .unwrap_err()
            .to_string()
            .contains("stale"));

        let (partial, partial_chunks) = chunks_from_bytes(b"in-flight snapshot", 21, 5, 4).unwrap();
        receiver.begin(&partial).unwrap();
        receiver.receive_chunk(&partial_chunks[0]).unwrap();
        let (newer, newer_chunks) = chunks_from_bytes(b"newer snapshot", 22, 6, 4).unwrap();
        receiver.begin(&newer).unwrap();
        for chunk in newer_chunks {
            receiver.receive_chunk(&chunk).unwrap();
        }
        receiver.install(&newer.snapshot_id).unwrap();
        let stale_stage = receiver.stage_path(&partial.snapshot_id);
        fs::create_dir(&stale_stage).unwrap();
        atomic_write(
            &stale_stage,
            MANIFEST_FILE,
            &serde_json::to_vec(&partial).unwrap(),
        )
        .unwrap();
        assert!(receiver
            .receive_chunk(&partial_chunks[1])
            .unwrap_err()
            .to_string()
            .contains("stale"));
        assert!(!receiver.stage_path(&partial.snapshot_id).exists());
        assert_eq!(receiver.installed_status().unwrap().unwrap().0, 22);
    }

    #[test]
    fn corrupt_stage_is_quarantined_during_recovery() {
        let temp = TempRoot::new();
        let receiver = SnapshotReceiver::open(&temp.0).unwrap();
        let traversal = SnapshotChunk::new("..", 0, vec![0]);
        assert!(receiver.receive_chunk(&traversal).is_err());
        assert!(temp.0.join("staging").is_dir());
        let (manifest, chunks) = chunks_from_bytes(b"integrity matters", 1, 1, 4).unwrap();
        receiver.begin(&manifest).unwrap();
        receiver.receive_chunk(&chunks[0]).unwrap();
        let path = chunk_path(&receiver.stage_path(&manifest.snapshot_id), 0);
        fs::write(path, b"bad").unwrap();
        assert!(receiver.begin(&manifest).is_err());
        let quarantine_count = fs::read_dir(temp.0.join("quarantine")).unwrap().count();
        assert_eq!(quarantine_count, 1);
    }

    #[test]
    fn incomplete_stage_initialization_is_restarted() {
        let temp = TempRoot::new();
        let receiver = SnapshotReceiver::open(&temp.0).unwrap();
        let (manifest, _) = chunks_from_bytes(b"restart initialization", 4, 2, 5).unwrap();
        fs::create_dir(receiver.stage_path(&manifest.snapshot_id)).unwrap();
        drop(receiver);

        let receiver = SnapshotReceiver::open(&temp.0).unwrap();
        assert!(!receiver.begin(&manifest).unwrap());
        assert_eq!(receiver.received_count(&manifest.snapshot_id).unwrap(), 0);
        assert_eq!(fs::read_dir(temp.0.join("quarantine")).unwrap().count(), 1);
    }

    #[test]
    fn publishes_a_durable_snapshot_directory_after_restart() {
        let temp = TempRoot::new();
        let receiver = SnapshotReceiver::open(&temp.0).unwrap();
        let payload = b"complete directory survived before pointer commit";
        let (manifest, chunks) = chunks_from_bytes(payload, 8, 3, 9).unwrap();
        receiver.begin(&manifest).unwrap();
        for chunk in &chunks {
            receiver.receive_chunk(chunk).unwrap();
        }

        let published = temp.0.join("published");
        let candidate = unique_temp_path(&published, "candidate");
        fs::create_dir(&candidate).unwrap();
        receiver
            .assemble_candidate(
                &manifest,
                &receiver.stage_path(&manifest.snapshot_id),
                &candidate,
            )
            .unwrap();
        fs::rename(&candidate, published.join(&manifest.snapshot_id)).unwrap();
        sync_dir(&published).unwrap();
        drop(receiver);

        let receiver = SnapshotReceiver::open(&temp.0).unwrap();
        assert_eq!(
            receiver.install(&manifest.snapshot_id).unwrap(),
            InstallOutcome::Installed
        );
        assert_eq!(
            receiver.installed_status().unwrap(),
            Some((8, 3, manifest.digest))
        );
    }
}
