pub mod chunker;
pub mod manifest;
pub mod store;

use chunker::{ChunkConfig, Chunker};
use manifest::{ChunkRef, Manifest};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use store::ObjectStore;

const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;
const MAX_MANIFEST_CHUNKS: usize = 500_000;
const MAX_SNAPSHOT_BYTES: u64 = 1 << 40;

#[derive(Debug)]
pub struct PackError(String);

impl std::fmt::Display for PackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PackError {}

impl From<io::Error> for PackError {
    fn from(value: io::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for PackError {
    fn from(value: String) -> Self {
        Self(value)
    }
}

fn write_manifest_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let file_name = path.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "manifest path has no filename")
    })?;
    let mut temp_path = PathBuf::new();
    let mut temp_file = None;
    for _ in 0..32 {
        let suffix = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut temp_name = file_name.to_os_string();
        temp_name.push(format!(".{}.{}.tmp", std::process::id(), suffix));
        temp_path = parent.join(temp_name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => {
                temp_file = Some(file);
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    let mut file = temp_file.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate manifest staging file",
        )
    })?;
    let result = (|| {
        use std::io::Write;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, path)?;
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    result
}

pub fn snapshot_file(
    store: &ObjectStore,
    input: impl AsRef<Path>,
    manifest_path: impl AsRef<Path>,
    config: ChunkConfig,
) -> Result<Manifest, PackError> {
    let input = input.as_ref();
    let metadata = fs::metadata(input)?;
    if metadata.len() > MAX_SNAPSHOT_BYTES {
        return Err(PackError("input exceeds maximum snapshot size".into()));
    }
    let file = fs::File::open(input)?;
    let chunker = Chunker::new(config).map_err(PackError)?;
    let mut refs = Vec::new();
    let mut total_length = 0u64;
    chunker.for_each_chunk_reader(file, 64 * 1024, |chunk| {
        if refs.len() >= MAX_MANIFEST_CHUNKS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot exceeds maximum manifest chunk count",
            ));
        }
        total_length = total_length
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "snapshot length overflow")
            })?;
        if total_length > MAX_SNAPSHOT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot exceeds maximum size",
            ));
        }
        let digest = store.put(&chunk)?;
        refs.push(ChunkRef {
            digest,
            length: chunk.len() as u64,
        });
        Ok(())
    })?;
    if total_length != metadata.len() {
        return Err(PackError(format!(
            "input changed during snapshot: read {total_length} bytes, metadata reported {}",
            metadata.len()
        )));
    }
    let manifest = Manifest::new(total_length, refs).map_err(PackError)?;
    let encoded = manifest.encode().map_err(PackError)?;
    if encoded.len() > MAX_MANIFEST_BYTES {
        return Err(PackError("encoded manifest exceeds maximum size".into()));
    }
    write_manifest_atomic(manifest_path.as_ref(), &encoded)?;
    Ok(manifest)
}

pub fn read_manifest(path: impl AsRef<Path>) -> Result<Manifest, PackError> {
    let mut file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take((MAX_MANIFEST_BYTES as u64) + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(PackError("manifest exceeds maximum encoded size".into()));
    }
    Manifest::decode(
        &bytes,
        MAX_MANIFEST_BYTES,
        MAX_MANIFEST_CHUNKS,
        MAX_SNAPSHOT_BYTES,
    )
    .map_err(PackError)
}

pub fn restore_to_bytes(store: &ObjectStore, manifest: &Manifest) -> Result<Vec<u8>, PackError> {
    manifest.validate().map_err(PackError)?;
    let capacity = usize::try_from(manifest.total_length)
        .map_err(|_| PackError("manifest total length exceeds addressable memory".into()))?;
    let mut restored = Vec::with_capacity(capacity);
    for reference in &manifest.chunks {
        let chunk = store.get(&reference.digest)?;
        if chunk.len() as u64 != reference.length {
            return Err(PackError(format!(
                "chunk {} has length {}, expected {}",
                reference.digest,
                chunk.len(),
                reference.length
            )));
        }
        restored.extend_from_slice(&chunk);
        if restored.len() as u64 > manifest.total_length {
            return Err(PackError(
                "reconstructed file exceeds manifest total length".into(),
            ));
        }
    }
    if restored.len() as u64 != manifest.total_length {
        return Err(PackError(format!(
            "reconstructed file has length {}, expected {}",
            restored.len(),
            manifest.total_length
        )));
    }
    Ok(restored)
}

pub fn restore_file(
    store: &ObjectStore,
    manifest: &Manifest,
    output: impl AsRef<Path>,
) -> Result<(), PackError> {
    let bytes = restore_to_bytes(store, manifest)?;
    write_manifest_atomic(output.as_ref(), &bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir() -> PathBuf {
        static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let suffix = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!(".test-{}-{stamp}-{suffix}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn snapshot_restores_without_a_base_version() {
        let directory = temp_dir();
        let input_path = directory.join("input.bin");
        let manifest_path = directory.join("snapshot.json");
        let content = b"content-defined snapshot".repeat(700);
        fs::write(&input_path, &content).unwrap();
        let store = ObjectStore::new(directory.join("store")).unwrap();
        let manifest =
            snapshot_file(&store, &input_path, &manifest_path, ChunkConfig::default()).unwrap();
        let decoded = read_manifest(&manifest_path).unwrap();
        assert_eq!(restore_to_bytes(&store, &decoded).unwrap(), content);
        assert_eq!(manifest.total_length, content.len() as u64);
        fs::remove_dir_all(directory).unwrap();
    }
}
