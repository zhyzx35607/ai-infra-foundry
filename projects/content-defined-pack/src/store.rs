use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Immutable SHA-256-addressed object storage for snapshot chunks.
#[derive(Debug, Clone)]
pub struct ObjectStore {
    root: PathBuf,
}

impl ObjectStore {
    pub fn new(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("objects/sha256"))?;
        fs::create_dir_all(root.join("tmp"))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Store a complete chunk and return its lowercase SHA-256 digest.
    ///
    /// A fully synced temporary file is linked into its final location. The
    /// hard-link operation is atomic and cannot replace an existing object.
    pub fn put(&self, bytes: &[u8]) -> io::Result<String> {
        let digest = hex(&Sha256::digest(bytes));
        let destination = self.object_path(&digest);
        let parent = destination
            .parent()
            .expect("object path always has a parent directory");
        fs::create_dir_all(parent)?;

        let (stage_path, mut stage_file) = self.create_stage()?;
        let stage = StagedFile::new(stage_path);
        stage_file.write_all(bytes)?;
        stage_file.sync_all()?;
        drop(stage_file);

        match fs::hard_link(stage.path(), &destination) {
            Ok(()) => sync_directory(parent)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                verify_path(&destination, &digest)?;
            }
            Err(error) => return Err(error),
        }

        // Keep the containing directory durable after the staging name is
        // removed as well as after publication.
        drop(stage);
        sync_directory(&self.root.join("tmp"))?;
        Ok(digest)
    }

    /// Read an object only after verifying that its contents match its name.
    pub fn get(&self, digest: &str) -> io::Result<Vec<u8>> {
        validate_digest(digest)?;
        let path = self.object_path(digest);
        let bytes = fs::read(&path)?;
        let actual = hex(&Sha256::digest(&bytes));
        if actual != digest {
            return Err(invalid_data(format!(
                "object digest mismatch for {digest}: found {actual}"
            )));
        }
        Ok(bytes)
    }

    /// Verify an object without retaining its complete contents in memory.
    pub fn verify(&self, digest: &str) -> io::Result<u64> {
        validate_digest(digest)?;
        verify_path(&self.object_path(digest), digest)
    }

    /// Return canonical object names found in the store, sorted lexically.
    pub fn list_digests(&self) -> io::Result<Vec<String>> {
        let root = self.root.join("objects/sha256");
        let mut digests = Vec::new();
        for shard in fs::read_dir(root)? {
            let shard = shard?;
            if !shard.file_type()?.is_dir() {
                continue;
            }
            let shard_name = shard.file_name();
            let Some(shard_name) = shard_name.to_str() else {
                continue;
            };
            if shard_name.len() != 2 || !is_lower_hex(shard_name) {
                continue;
            }

            for object in fs::read_dir(shard.path())? {
                let object = object?;
                if !object.file_type()?.is_file() {
                    continue;
                }
                let name = object.file_name();
                let Some(digest) = name.to_str() else {
                    continue;
                };
                if digest.len() == 64 && is_lower_hex(digest) && digest.starts_with(shard_name) {
                    digests.push(digest.to_owned());
                }
            }
        }
        digests.sort_unstable();
        Ok(digests)
    }

    fn object_path(&self, digest: &str) -> PathBuf {
        self.root
            .join("objects/sha256")
            .join(&digest[..2])
            .join(digest)
    }

    fn create_stage(&self) -> io::Result<(PathBuf, File)> {
        let temp_dir = self.root.join("tmp");
        for _ in 0..128 {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = temp_dir.join(format!("chunk-{}-{id:016x}.tmp", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok((path, file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique staging file",
        ))
    }
}

struct StagedFile {
    path: PathBuf,
}

impl StagedFile {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn validate_digest(digest: &str) -> io::Result<()> {
    if digest.len() != 64 || !is_lower_hex(digest) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "digest must be 64 lowercase hexadecimal characters",
        ));
    }
    Ok(())
}

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn verify_path(path: &Path, expected_digest: &str) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut length = 0_u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
        length = length
            .checked_add(count as u64)
            .ok_or_else(|| invalid_data("object length overflow"))?;
    }
    let actual_digest = hex(&hasher.finalize());
    if actual_digest != expected_digest {
        return Err(invalid_data(format!(
            "object digest mismatch for {expected_digest}: found {actual_digest}"
        )));
    }
    Ok(length)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::ObjectStore;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock is after the Unix epoch")
                .as_nanos();
            let path = std::env::current_dir()
                .expect("current directory")
                .join(format!(".object-store-test-{}-{nonce}", std::process::id()));
            fs::create_dir(&path).expect("create isolated test directory");
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn publishes_deduplicates_and_verifies_objects() {
        let temp = TestDir::new();
        let store = ObjectStore::new(&temp.0).expect("create store");
        let bytes = b"identical immutable chunk";
        let digest = store.put(bytes).expect("publish object");

        assert_eq!(store.put(bytes).expect("deduplicate object"), digest);
        assert_eq!(store.get(&digest).expect("read verified object"), bytes);
        assert_eq!(
            store.verify(&digest).expect("verify object"),
            bytes.len() as u64
        );
        assert_eq!(store.list_digests().expect("list objects"), vec![digest]);
        assert!(fs::read_dir(temp.0.join("tmp"))
            .expect("read staging directory")
            .next()
            .is_none());
    }

    #[test]
    fn rejects_corrupted_object_contents() {
        let temp = TestDir::new();
        let store = ObjectStore::new(&temp.0).expect("create store");
        let digest = store.put(b"original bytes").expect("publish object");
        fs::write(store.object_path(&digest), b"corrupted bytes").expect("corrupt fixture");

        assert_eq!(
            store.get(&digest).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert_eq!(
            store.verify(&digest).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn concurrent_writers_publish_one_valid_object() {
        let temp = TestDir::new();
        let store = Arc::new(ObjectStore::new(&temp.0).expect("create store"));
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let store = Arc::clone(&store);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    store.put(b"same content from concurrent writers")
                })
            })
            .collect();
        let digests: Vec<_> = threads
            .into_iter()
            .map(|thread| {
                thread
                    .join()
                    .expect("writer thread")
                    .expect("publish object")
            })
            .collect();

        assert!(digests.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(store.list_digests().expect("list objects").len(), 1);
        assert_eq!(
            store.get(&digests[0]).expect("read published object"),
            b"same content from concurrent writers"
        );
    }
}
