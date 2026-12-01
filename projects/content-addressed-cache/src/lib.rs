use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const KEY_DOMAIN: &[u8] = b"content-addressed-cache\0v1\0";
const INDEX_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(String);

impl Key {
    pub fn from_digest(digest: [u8; 32]) -> Self {
        Self(hex::encode(digest))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    fn parse(s: &str) -> Result<Self, Error> {
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidKey);
        }
        Ok(Self(s.to_ascii_lowercase()))
    }
}

pub fn content_key<R: Read>(
    namespace: &str,
    mut reader: R,
    limit: u64,
) -> Result<(Key, u64), Error> {
    let mut h = Sha256::new();
    h.update(KEY_DOMAIN);
    h.update((namespace.len() as u64).to_be_bytes());
    h.update(namespace.as_bytes());
    let mut size = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size = size
            .checked_add(n as u64)
            .ok_or(Error::TooLarge { limit })?;
        if size > limit {
            return Err(Error::TooLarge { limit });
        }
        h.update(&buf[..n]);
    }
    Ok((Key::from_digest(h.finalize().into()), size))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    size: u64,
    last_access: u64,
    namespace: String,
}
#[derive(Debug, Serialize, Deserialize)]
struct Index {
    version: u32,
    entries: BTreeMap<String, Entry>,
}
impl Default for Index {
    fn default() -> Self {
        Self {
            version: INDEX_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    InvalidKey,
    TooLarge { limit: u64 },
    DigestMismatch { expected: Key, actual: Key },
    Missing(Key),
    Corrupt(Key),
    InvalidIndex(String),
    CacheFull { needed: u64, budget: u64 },
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::InvalidKey => write!(f, "invalid key"),
            Self::TooLarge { limit } => write!(f, "artifact exceeds size limit {limit}"),
            Self::DigestMismatch { expected, actual } => write!(
                f,
                "digest mismatch: expected {}, got {}",
                expected.as_str(),
                actual.as_str()
            ),
            Self::Missing(k) => write!(f, "missing object {}", k.as_str()),
            Self::Corrupt(k) => write!(f, "corrupt object {}", k.as_str()),
            Self::InvalidIndex(s) => write!(f, "invalid cache index: {s}"),
            Self::CacheFull { needed, budget } => {
                write!(f, "object size {needed} exceeds cache budget {budget}")
            }
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PutOutcome {
    pub key: Key,
    pub size: u64,
    pub already_present: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct VerifyOutcome {
    pub key: Key,
    pub size: u64,
    pub valid: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct PruneOutcome {
    pub removed: Vec<Key>,
    pub bytes: u64,
    pub remaining_bytes: u64,
}

pub struct Cache {
    root: PathBuf,
    max_object_size: u64,
}
impl Cache {
    pub fn open(path: impl AsRef<Path>, max_object_size: u64) -> Result<Self, Error> {
        let root = path.as_ref().to_path_buf();
        fs::create_dir_all(root.join("objects"))?;
        fs::create_dir_all(root.join("tmp"))?;
        let cache = Self {
            root,
            max_object_size,
        };
        let _guard = cache.lock("index.lock")?;
        let _ = cache.load_index()?;
        Ok(cache)
    }
    fn object_path(&self, key: &Key) -> PathBuf {
        self.root
            .join("objects")
            .join(&key.0[..2])
            .join(&key.0[2..])
    }
    fn lock(&self, name: &str) -> Result<Lock, Error> {
        let path = self.root.join(name);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        file.lock_exclusive()?;
        Ok(Lock { path, _file: file })
    }
    fn load_index(&self) -> Result<Index, Error> {
        let path = self.root.join("index.json");
        match fs::read(path) {
            Ok(bytes) => {
                let idx: Index = serde_json::from_slice(&bytes)
                    .map_err(|e| Error::InvalidIndex(e.to_string()))?;
                if idx.version != INDEX_VERSION {
                    return Err(Error::InvalidIndex(format!(
                        "unsupported version {}",
                        idx.version
                    )));
                }
                for key in idx.entries.keys() {
                    Key::parse(key)?;
                }
                Ok(idx)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Index::default()),
            Err(e) => Err(e.into()),
        }
    }
    fn save_index(&self, index: &Index) -> Result<(), Error> {
        let temp = self.root.join(format!("index.{}.tmp", unique_id()));
        let bytes = serde_json::to_vec(index).map_err(|e| Error::InvalidIndex(e.to_string()))?;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        fs::rename(&temp, self.root.join("index.json"))?;
        sync_dir(&self.root)?;
        Ok(())
    }
    pub fn put<R: Read>(
        &self,
        namespace: &str,
        mut input: R,
        expected: Option<&Key>,
    ) -> Result<PutOutcome, Error> {
        let mut hasher = Sha256::new();
        hasher.update(KEY_DOMAIN);
        hasher.update((namespace.len() as u64).to_be_bytes());
        hasher.update(namespace.as_bytes());
        let id = unique_id();
        let temp = self.root.join("tmp").join(format!("object-{id}"));
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let mut size = 0u64;
        let mut buf = [0u8; 64 * 1024];
        let result = (|| {
            loop {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                size = size.checked_add(n as u64).ok_or(Error::TooLarge {
                    limit: self.max_object_size,
                })?;
                if size > self.max_object_size {
                    return Err(Error::TooLarge {
                        limit: self.max_object_size,
                    });
                }
                hasher.update(&buf[..n]);
                out.write_all(&buf[..n])?;
            }
            out.sync_all()?;
            drop(out);
            let key = Key::from_digest(hasher.finalize().into());
            if let Some(expected) = expected {
                if expected != &key {
                    return Err(Error::DigestMismatch {
                        expected: expected.clone(),
                        actual: key,
                    });
                }
            }
            let _object_guard = self.lock(&format!("{}.lock", key.as_str()))?;
            let _index_guard = self.lock("index.lock")?;
            let mut index = self.load_index()?;
            let path = self.object_path(&key);
            fs::create_dir_all(path.parent().expect("object parent"))?;
            let already_present = match fs::read(&path) {
                Ok(existing)
                    if existing.len() as u64 == size
                        && object_digest(&existing, namespace, true) == key =>
                {
                    true
                }
                Ok(_) => {
                    fs::remove_file(&path)?;
                    false
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            };
            if !already_present {
                fs::rename(&temp, &path)?;
                sync_dir(path.parent().expect("object parent"))?;
            }
            index.entries.insert(
                key.0.clone(),
                Entry {
                    size,
                    last_access: now(),
                    namespace: namespace.to_owned(),
                },
            );
            self.save_index(&index)?;
            Ok(PutOutcome {
                key,
                size,
                already_present,
            })
        })();
        if temp.exists() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
    pub fn get(&self, key: &Key) -> Result<Vec<u8>, Error> {
        let _guard = self.lock("index.lock")?;
        let mut index = self.load_index()?;
        let entry = index
            .entries
            .get_mut(&key.0)
            .ok_or_else(|| Error::Missing(key.clone()))?;
        let path = self.object_path(key);
        let bytes = fs::read(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Error::Corrupt(key.clone())
            } else {
                Error::Io(e)
            }
        })?;
        if bytes.len() as u64 != entry.size || object_digest(&bytes, &entry.namespace, true) != *key
        {
            return Err(Error::Corrupt(key.clone()));
        }
        entry.last_access = now();
        self.save_index(&index)?;
        Ok(bytes)
    }
    pub fn verify(&self, key: &Key) -> Result<VerifyOutcome, Error> {
        let _guard = self.lock("index.lock")?;
        let index = self.load_index()?;
        let entry = index
            .entries
            .get(&key.0)
            .ok_or_else(|| Error::Missing(key.clone()))?;
        let bytes = fs::read(self.object_path(key)).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Error::Corrupt(key.clone())
            } else {
                Error::Io(e)
            }
        })?;
        let valid = bytes.len() as u64 == entry.size
            && object_digest(&bytes, &entry.namespace, true) == *key;
        Ok(VerifyOutcome {
            key: key.clone(),
            size: bytes.len() as u64,
            valid,
        })
    }
    pub fn inspect(&self) -> Result<InspectOutcome, Error> {
        let _guard = self.lock("index.lock")?;
        let index = self.load_index()?;
        let bytes = index.entries.values().map(|e| e.size).sum();
        Ok(InspectOutcome {
            objects: index.entries.len(),
            bytes,
            entries: index
                .entries
                .into_iter()
                .map(|(k, e)| InspectEntry {
                    key: Key(k),
                    size: e.size,
                    last_access: e.last_access,
                })
                .collect(),
        })
    }
    pub fn prune(&self, budget: u64) -> Result<PruneOutcome, Error> {
        let _guard = self.lock("index.lock")?;
        let mut index = self.load_index()?;
        let mut total: u64 = index.entries.values().map(|e| e.size).sum();
        let mut ordered: Vec<_> = index
            .entries
            .iter()
            .map(|(k, e)| (e.last_access, k.clone(), e.size))
            .collect();
        ordered.sort();
        let mut removed = Vec::new();
        let mut bytes = 0;
        for (_, k, size) in ordered {
            if total <= budget {
                break;
            }
            let key = Key(k.clone());
            match fs::remove_file(self.object_path(&key)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            index.entries.remove(&k);
            total -= size;
            bytes += size;
            removed.push(key);
        }
        self.save_index(&index)?;
        Ok(PruneOutcome {
            removed,
            bytes,
            remaining_bytes: total,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectEntry {
    pub key: Key,
    pub size: u64,
    pub last_access: u64,
}
#[derive(Debug, Clone, Serialize)]
pub struct InspectOutcome {
    pub objects: usize,
    pub bytes: u64,
    pub entries: Vec<InspectEntry>,
}
struct Lock {
    path: PathBuf,
    _file: File,
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self._file.unlock();
        let _ = &self.path;
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn unique_id() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}
fn sync_dir(path: &Path) -> Result<(), Error> {
    File::open(path)?.sync_all()?;
    Ok(())
}
fn object_digest(bytes: &[u8], namespace: &str, domain: bool) -> Key {
    let mut h = Sha256::new();
    if domain {
        h.update(KEY_DOMAIN);
        h.update((namespace.len() as u64).to_be_bytes());
        h.update(namespace.as_bytes());
    }
    h.update(bytes);
    Key::from_digest(h.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    #[test]
    fn concurrent_population_and_verified_read() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"large build artifact".repeat(8192);
        let mut threads = Vec::new();
        for _ in 0..6 {
            let root = dir.path().to_path_buf();
            let data = bytes.clone();
            threads.push(thread::spawn(move || {
                Cache::open(root, 1_000_000)
                    .unwrap()
                    .put("build", &data[..], None)
                    .unwrap()
            }));
        }
        let outcomes: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert!(outcomes.iter().all(|o| o.key == outcomes[0].key));
        let cache = Cache::open(dir.path(), 1_000_000).unwrap();
        assert_eq!(cache.get(&outcomes[0].key).unwrap(), bytes);
        assert!(cache.verify(&outcomes[0].key).unwrap().valid);
    }
    #[test]
    fn corruption_is_reported_and_prune_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 1024).unwrap();
        let a = cache.put("n", &b"aaaa"[..], None).unwrap();
        let _b = cache.put("n", &b"bbbbbb"[..], None).unwrap();
        let path = cache.object_path(&a.key);
        fs::write(path, b"bad").unwrap();
        assert!(matches!(cache.get(&a.key), Err(Error::Corrupt(_))));
        let pruned = cache.prune(6).unwrap();
        assert!(pruned.remaining_bytes <= 6);
        assert_eq!(pruned.removed.len(), 1);
        assert!(cache.inspect().unwrap().bytes <= 6);
    }
}
