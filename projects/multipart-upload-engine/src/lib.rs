use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use thiserror::Error;

const MANIFEST_VERSION: u32 = 1;
const STREAM_BUFFER_SIZE: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lifecycle {
    Open,
    Completed { sha256: String, size: u64 },
    Aborted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartRecord {
    pub number: u32,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub upload_id: String,
    pub expected_parts: u32,
    pub max_part_size: u64,
    pub lifecycle: Lifecycle,
    pub parts: BTreeMap<u32, PartRecord>,
}

#[derive(Debug, Error)]
pub enum UploadError {
    #[error("invalid part number {0}")]
    InvalidPart(u32),
    #[error("part {0} exceeds configured size bound")]
    PartTooLarge(u32),
    #[error("part {0} conflicts with a previously accepted part")]
    ConflictingPart(u32),
    #[error("upload is not open")]
    NotOpen,
    #[error("upload is incomplete; missing parts: {0:?}")]
    Incomplete(Vec<u32>),
    #[error("checksum mismatch")]
    ChecksumMismatch,
    #[error("manifest version {0} is unsupported")]
    UnsupportedVersion(u32),
    #[error("manifest is corrupt: {0}")]
    CorruptManifest(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Storage adapters stream a part into durable storage without retaining its body in memory.
pub trait PartStore {
    fn put_part<R: Read>(
        &mut self,
        upload_id: &str,
        number: u32,
        reader: &mut R,
        max_size: u64,
        expected_sha256: Option<&str>,
    ) -> Result<(u64, String), UploadError>;
    fn read_part(&self, upload_id: &str, number: u32) -> io::Result<Box<dyn Read + '_>>;
}

#[derive(Debug, Clone)]
pub struct FilePartStore {
    root: PathBuf,
}

impl FilePartStore {
    pub fn new(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn part_path(&self, id: &str, number: u32) -> PathBuf {
        let safe_id: String = id.bytes().map(|byte| format!("{byte:02x}")).collect();
        self.root.join(format!("{safe_id}.{number}.part"))
    }
}

impl PartStore for FilePartStore {
    fn put_part<R: Read>(
        &mut self,
        upload_id: &str,
        number: u32,
        reader: &mut R,
        max_size: u64,
        expected_sha256: Option<&str>,
    ) -> Result<(u64, String), UploadError> {
        let path = self.part_path(upload_id, number);
        let temporary = path.with_extension("part.tmp");
        let write_result = (|| {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&temporary)?;
            let mut hash = Sha256::new();
            let mut size = 0u64;
            let mut buffer = [0; STREAM_BUFFER_SIZE];
            loop {
                let count = reader.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                size = size.checked_add(count as u64).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "part size overflow")
                })?;
                if size > max_size {
                    return Err(UploadError::PartTooLarge(number));
                }
                hash.update(&buffer[..count]);
                file.write_all(&buffer[..count])?;
            }
            let digest = format!("{:x}", hash.finalize());
            if expected_sha256.is_some_and(|expected| expected != digest) {
                return Err(UploadError::ChecksumMismatch);
            }
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, &path)?;
            Ok((size, digest))
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        write_result
    }

    fn read_part(&self, upload_id: &str, number: u32) -> io::Result<Box<dyn Read + '_>> {
        Ok(Box::new(File::open(self.part_path(upload_id, number))?))
    }
}

pub struct UploadEngine<S> {
    manifest: Manifest,
    manifest_path: PathBuf,
    store: S,
}

impl<S: PartStore> UploadEngine<S> {
    pub fn create(
        upload_id: impl Into<String>,
        expected_parts: u32,
        max_part_size: u64,
        manifest_path: impl Into<PathBuf>,
        store: S,
    ) -> Result<Self, UploadError> {
        if expected_parts == 0 {
            return Err(UploadError::InvalidPart(0));
        }
        let engine = Self {
            manifest: Manifest {
                version: MANIFEST_VERSION,
                upload_id: upload_id.into(),
                expected_parts,
                max_part_size,
                lifecycle: Lifecycle::Open,
                parts: BTreeMap::new(),
            },
            manifest_path: manifest_path.into(),
            store,
        };
        engine.persist()?;
        Ok(engine)
    }

    pub fn recover(manifest_path: impl Into<PathBuf>, store: S) -> Result<Self, UploadError> {
        let path = manifest_path.into();
        let bytes = fs::read(&path)?;
        let header: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|error| UploadError::CorruptManifest(error.to_string()))?;
        if let Some(version) = header.get("version").and_then(serde_json::Value::as_u64) {
            if version != u64::from(MANIFEST_VERSION) {
                return Err(UploadError::UnsupportedVersion(version as u32));
            }
        }
        let manifest: Manifest = serde_json::from_slice(&bytes)
            .map_err(|error| UploadError::CorruptManifest(error.to_string()))?;
        if manifest.version != MANIFEST_VERSION {
            return Err(UploadError::UnsupportedVersion(manifest.version));
        }
        let engine = Self {
            manifest,
            manifest_path: path,
            store,
        };
        engine.validate_manifest()?;
        Ok(engine)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn into_store(self) -> S {
        self.store
    }

    fn ensure_open(&self) -> Result<(), UploadError> {
        if self.manifest.lifecycle == Lifecycle::Open {
            Ok(())
        } else {
            Err(UploadError::NotOpen)
        }
    }

    fn part_valid(&self, number: u32) -> bool {
        number > 0 && number <= self.manifest.expected_parts
    }

    fn persist(&self) -> Result<(), UploadError> {
        let path = &self.manifest_path;
        let parent = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let temporary = path.with_extension("manifest.tmp");
        let bytes = serde_json::to_vec(&self.manifest)?;
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }

    fn validate_manifest(&self) -> Result<(), UploadError> {
        let valid_digest = |digest: &str| {
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        if self.manifest.expected_parts == 0
            || self.manifest.upload_id.is_empty()
            || self.manifest.parts.iter().any(|(number, part)| {
                !self.part_valid(*number)
                    || part.number != *number
                    || part.size > self.manifest.max_part_size
                    || !valid_digest(&part.sha256)
            })
        {
            return Err(UploadError::CorruptManifest("invalid part metadata".into()));
        }
        if let Lifecycle::Completed { sha256, size } = &self.manifest.lifecycle {
            let complete = self.manifest.parts.len() == self.manifest.expected_parts as usize;
            let total = self
                .manifest
                .parts
                .values()
                .try_fold(0u64, |sum, part| sum.checked_add(part.size));
            if !complete || !valid_digest(sha256) || total != Some(*size) {
                return Err(UploadError::CorruptManifest(
                    "invalid completed state".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn put_part<R: Read>(
        &mut self,
        number: u32,
        reader: &mut R,
        expected_sha256: Option<&str>,
    ) -> Result<PartRecord, UploadError> {
        self.ensure_open()?;
        if !self.part_valid(number) {
            return Err(UploadError::InvalidPart(number));
        }
        if let Some(previous) = self.manifest.parts.get(&number) {
            let (size, digest) = hash_bounded(reader, number, self.manifest.max_part_size)?;
            if expected_sha256.is_some_and(|expected| expected != digest) {
                return Err(UploadError::ChecksumMismatch);
            }
            return if previous.size == size && previous.sha256 == digest {
                Ok(previous.clone())
            } else {
                Err(UploadError::ConflictingPart(number))
            };
        }
        let (size, sha256) = self.store.put_part(
            &self.manifest.upload_id,
            number,
            reader,
            self.manifest.max_part_size,
            expected_sha256,
        )?;
        let record = PartRecord {
            number,
            size,
            sha256,
        };
        self.manifest.parts.insert(number, record.clone());
        self.persist()?;
        Ok(record)
    }

    pub fn reconcile(&self) -> Result<(), UploadError> {
        for (number, record) in &self.manifest.parts {
            let mut reader = self.store.read_part(&self.manifest.upload_id, *number)?;
            let (size, digest) = hash_reader(&mut reader)?;
            if size != record.size || digest != record.sha256 {
                return Err(UploadError::ChecksumMismatch);
            }
        }
        Ok(())
    }

    pub fn complete(
        &mut self,
        expected_object_sha256: Option<&str>,
    ) -> Result<(String, u64), UploadError> {
        self.ensure_open()?;
        let missing: Vec<u32> = (1..=self.manifest.expected_parts)
            .filter(|number| !self.manifest.parts.contains_key(number))
            .collect();
        if !missing.is_empty() {
            return Err(UploadError::Incomplete(missing));
        }
        self.reconcile()?;
        let mut whole_hash = Sha256::new();
        let mut total = 0u64;
        for number in 1..=self.manifest.expected_parts {
            let mut reader = self.store.read_part(&self.manifest.upload_id, number)?;
            let (size, digest) = hash_and_update(&mut reader, &mut whole_hash)?;
            let record = &self.manifest.parts[&number];
            if size != record.size || digest != record.sha256 {
                return Err(UploadError::ChecksumMismatch);
            }
            total = total
                .checked_add(size)
                .ok_or(UploadError::ChecksumMismatch)?;
        }
        let digest = format!("{:x}", whole_hash.finalize());
        if expected_object_sha256.is_some_and(|expected| expected != digest) {
            return Err(UploadError::ChecksumMismatch);
        }
        self.manifest.lifecycle = Lifecycle::Completed {
            sha256: digest.clone(),
            size: total,
        };
        self.persist()?;
        Ok((digest, total))
    }

    pub fn abort(&mut self) -> Result<(), UploadError> {
        self.ensure_open()?;
        self.manifest.lifecycle = Lifecycle::Aborted;
        self.persist()
    }
}

fn hash_reader(reader: &mut dyn Read) -> Result<(u64, String), UploadError> {
    hash_and_update(reader, &mut Sha256::new())
}

fn hash_bounded(
    reader: &mut dyn Read,
    number: u32,
    maximum: u64,
) -> Result<(u64, String), UploadError> {
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0; STREAM_BUFFER_SIZE];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size = size
            .checked_add(count as u64)
            .ok_or(UploadError::PartTooLarge(number))?;
        if size > maximum {
            return Err(UploadError::PartTooLarge(number));
        }
        hash.update(&buffer[..count]);
    }
    Ok((size, format!("{:x}", hash.finalize())))
}

fn hash_and_update(
    reader: &mut dyn Read,
    whole: &mut Sha256,
) -> Result<(u64, String), UploadError> {
    let mut part = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0; STREAM_BUFFER_SIZE];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size = size
            .checked_add(count as u64)
            .ok_or(UploadError::ChecksumMismatch)?;
        part.update(&buffer[..count]);
        whole.update(&buffer[..count]);
    }
    Ok((size, format!("{:x}", part.finalize())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn setup() -> (tempfile::TempDir, UploadEngine<FilePartStore>) {
        let directory = tempfile::tempdir().unwrap();
        let store = FilePartStore::new(directory.path().join("parts")).unwrap();
        let engine = UploadEngine::create(
            "upload",
            3,
            32,
            directory.path().join("manifest.json"),
            store,
        )
        .unwrap();
        (directory, engine)
    }

    #[test]
    fn lifecycle_retry_recovery_and_stream_bounds() {
        let (directory, mut engine) = setup();
        assert!(matches!(
            engine.complete(None),
            Err(UploadError::Incomplete(_))
        ));
        for (number, bytes) in [(3, b"c".as_slice()), (1, b"a"), (2, b"b")] {
            engine
                .put_part(number, &mut Cursor::new(bytes), None)
                .unwrap();
        }
        engine.put_part(1, &mut Cursor::new(b"a"), None).unwrap();
        assert!(matches!(
            engine.put_part(1, &mut Cursor::new(b"x"), None),
            Err(UploadError::ConflictingPart(1))
        ));
        assert!(matches!(
            engine.put_part(2, &mut Cursor::new([0; 33]), None),
            Err(UploadError::PartTooLarge(2))
        ));
        let (digest, size) = engine.complete(None).unwrap();
        assert_eq!(size, 3);
        drop(engine);
        let store = FilePartStore::new(directory.path().join("parts")).unwrap();
        let mut recovered =
            UploadEngine::recover(directory.path().join("manifest.json"), store).unwrap();
        assert_eq!(
            recovered.manifest().lifecycle,
            Lifecycle::Completed {
                sha256: digest,
                size
            }
        );
        assert!(matches!(recovered.abort(), Err(UploadError::NotOpen)));
    }

    #[test]
    fn checksum_rejection_and_manifest_validation() {
        let (directory, mut engine) = setup();
        assert!(matches!(
            engine.put_part(1, &mut Cursor::new(b"data"), Some("bad")),
            Err(UploadError::ChecksumMismatch)
        ));
        assert!(!directory.path().join("parts/upload.1.part").exists());
        let manifest = directory.path().join("bad.json");
        fs::write(&manifest, br#"{"version":9}"#).unwrap();
        assert!(matches!(
            UploadEngine::recover(manifest, FilePartStore::new(directory.path()).unwrap()),
            Err(UploadError::UnsupportedVersion(9))
        ));
    }

    #[test]
    fn abort_is_persisted_and_terminal() {
        let (directory, mut engine) = setup();
        engine.abort().unwrap();
        assert_eq!(engine.manifest().lifecycle, Lifecycle::Aborted);
        assert!(matches!(
            engine.put_part(1, &mut Cursor::new(b"a"), None),
            Err(UploadError::NotOpen)
        ));
        drop(engine);
        let store = FilePartStore::new(directory.path().join("parts")).unwrap();
        let recovered =
            UploadEngine::recover(directory.path().join("manifest.json"), store).unwrap();
        assert_eq!(recovered.manifest().lifecycle, Lifecycle::Aborted);
    }
}
