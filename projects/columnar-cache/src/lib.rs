use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

const MAGIC: &[u8; 8] = b"CCACHE01";
const MAX_FRAME: usize = 512 * 1024 * 1024;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(String),
    Corrupt(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O: {e}"),
            Self::Invalid(s) | Self::Corrupt(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// Values are stored as a compact columnar payload: each column has a type tag and
/// a sequence of JSON values. Request values are canonicalized before hashing.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub values: Vec<serde_json::Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub schema: String,
    pub version: u32,
    pub columns: Vec<Column>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub hits: u64,
    pub misses: u64,
    pub writes: u64,
    pub evictions: u64,
    pub bytes: u64,
}
#[derive(Clone)]
struct Entry {
    file: PathBuf,
    len: u64,
    last: u64,
    pins: usize,
}
struct State {
    entries: HashMap<String, Entry>,
    tick: u64,
    used: u64,
    stats: Stats,
}
struct Inner {
    root: PathBuf,
    budget: u64,
    state: Mutex<State>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}
#[derive(Clone)]
pub struct Cache {
    inner: Arc<Inner>,
}
pub struct PinnedRecord {
    pub record: Record,
    inner: Arc<Inner>,
    key: String,
}
impl Drop for PinnedRecord {
    fn drop(&mut self) {
        if let Ok(mut s) = self.inner.state.lock() {
            if let Some(e) = s.entries.get_mut(&self.key) {
                e.pins = e.pins.saturating_sub(1);
            }
        }
    }
}

fn canonical(v: &serde_json::Value, out: &mut Vec<u8>) {
    match v {
        serde_json::Value::Null => out.extend_from_slice(b"n"),
        serde_json::Value::Bool(b) => out.extend_from_slice(if *b { b"t" } else { b"f" }),
        serde_json::Value::Number(n) => {
            out.push(b'#');
            out.extend_from_slice(n.to_string().as_bytes());
            out.push(0)
        }
        serde_json::Value::String(s) => {
            out.push(b's');
            out.extend_from_slice(&(s.len() as u64).to_be_bytes());
            out.extend_from_slice(s.as_bytes())
        }
        serde_json::Value::Array(a) => {
            out.push(b'[');
            for x in a {
                canonical(x, out)
            }
            out.push(b']')
        }
        serde_json::Value::Object(m) => {
            out.push(b'{');
            let mut keys: Vec<_> = m.keys().collect();
            keys.sort();
            for k in keys {
                canonical(&serde_json::Value::String(k.clone()), out);
                canonical(&m[k], out)
            }
            out.push(b'}')
        }
    }
}
pub fn cache_key(namespace: &str, version: u32, request: &serde_json::Value) -> String {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"columnar-cache\0");
    bytes.extend_from_slice(&(namespace.len() as u64).to_be_bytes());
    bytes.extend_from_slice(namespace.as_bytes());
    bytes.extend_from_slice(&version.to_be_bytes());
    canonical(request, &mut bytes);
    hex::encode(sha256(&bytes))
}
fn sha256(input: &[u8]) -> [u8; 32] {
    Sha256::digest(input).into()
}
fn checksum(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)))
        }
    }
    !crc
}
fn decode_key(k: &str) -> Result<()> {
    if k.len() != 64 || !k.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Invalid("key must be a SHA-256 hex digest".into()));
    }
    Ok(())
}
fn encode(record: &Record) -> Result<Vec<u8>> {
    serde_json::to_vec(record).map_err(|e| Error::Invalid(e.to_string()))
}
fn segment_path(root: &Path, key: &str) -> PathBuf {
    root.join("segments").join(format!("{key}.seg"))
}
impl Cache {
    pub fn open(path: impl AsRef<Path>, budget: u64) -> Result<Self> {
        let root = path.as_ref().to_path_buf();
        fs::create_dir_all(root.join("segments"))?;
        let mut entries = HashMap::new();
        let mut used = 0;
        for item in fs::read_dir(root.join("segments"))? {
            let item = item?;
            let p = item.path();
            if p.extension().and_then(|x| x.to_str()) != Some("seg") {
                continue;
            }
            let Some(key) = p.file_stem().and_then(|x| x.to_str()).map(str::to_owned) else {
                continue;
            };
            if decode_key(&key).is_err() {
                continue;
            }
            match read_segment(&p, &key) {
                Ok(Some((_, len))) => {
                    used += len;
                    entries.insert(
                        key,
                        Entry {
                            file: p,
                            len,
                            last: 0,
                            pins: 0,
                        },
                    );
                }
                _ => { /* corrupt segments are isolated and skipped */ }
            }
        }
        let cache = Self {
            inner: Arc::new(Inner {
                root,
                budget,
                state: Mutex::new(State {
                    entries,
                    tick: 0,
                    used,
                    stats: Stats {
                        bytes: used,
                        ..Stats::default()
                    },
                }),
                locks: Mutex::new(HashMap::new()),
            }),
        };
        cache.evict();
        Ok(cache)
    }
    pub fn key(namespace: &str, version: u32, request: &serde_json::Value) -> String {
        cache_key(namespace, version, request)
    }
    pub fn get(&self, key: &str) -> Result<Option<PinnedRecord>> {
        decode_key(key)?;
        let record = {
            let mut s = self.inner.state.lock().unwrap();
            s.tick += 1;
            let tick = s.tick;
            let path = match s.entries.get_mut(key) {
                Some(e) => {
                    e.last = tick;
                    e.pins += 1;
                    Some(e.file.clone())
                }
                None => None,
            };
            if path.is_some() {
                s.stats.hits += 1;
            } else {
                s.stats.misses += 1;
            }
            path
        };
        let Some(p) = record else { return Ok(None) };
        match read_segment(&p, key) {
            Ok(Some((r, _))) => Ok(Some(PinnedRecord {
                record: r,
                inner: self.inner.clone(),
                key: key.into(),
            })),
            _ => {
                let mut s = self.inner.state.lock().unwrap();
                if let Some(e) = s.entries.remove(key) {
                    s.used = s.used.saturating_sub(e.len);
                    s.stats.bytes = s.used;
                }
                Ok(None)
            }
        }
    }
    pub fn put(&self, key: &str, record: &Record) -> Result<()> {
        decode_key(key)?;
        let lk = {
            let mut l = self.inner.locks.lock().unwrap();
            l.entry(key.into())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _guard = lk.lock().unwrap();
        let data = encode(record)?;
        if data.len() > MAX_FRAME {
            return Err(Error::Invalid("record too large".into()));
        }
        let path = segment_path(&self.inner.root, key);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = path.with_extension(format!("tmp-{}-{nonce}", std::process::id()));
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(MAGIC)?;
        f.write_all(&(data.len() as u64).to_be_bytes())?;
        f.write_all(&checksum(&data).to_be_bytes())?;
        f.write_all(&data)?;
        f.sync_all()?;
        match fs::hard_link(&tmp, &path) {
            Ok(()) => {
                fs::remove_file(&tmp)?;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&tmp);
                if let Some((existing, len)) = read_segment(&path, key)? {
                    if existing == *record {
                        let mut s = self.inner.state.lock().unwrap();
                        if !s.entries.contains_key(key) {
                            s.tick += 1;
                            let tick = s.tick;
                            s.used = s.used.saturating_add(len);
                            s.stats.bytes = s.used;
                            s.entries.insert(
                                key.into(),
                                Entry {
                                    file: path,
                                    len,
                                    last: tick,
                                    pins: 0,
                                },
                            );
                        }
                        drop(s);
                        self.evict();
                        return Ok(());
                    }
                    return Err(Error::Invalid(
                        "immutable cache key already contains a different record".into(),
                    ));
                }
                return Err(Error::Corrupt(format!(
                    "existing segment for {key} is invalid"
                )));
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e.into());
            }
        }
        if let Ok(dir) = File::open(path.parent().unwrap()) {
            let _ = dir.sync_all();
        }
        let len = (20 + data.len()) as u64;
        {
            let mut s = self.inner.state.lock().unwrap();
            if let Some(old) = s.entries.remove(key) {
                s.used = s.used.saturating_sub(old.len)
            }
            s.tick += 1;
            let tick = s.tick;
            s.used += len;
            s.stats.bytes = s.used;
            s.stats.writes += 1;
            s.entries.insert(
                key.into(),
                Entry {
                    file: path,
                    len,
                    last: tick,
                    pins: 0,
                },
            );
        }
        self.evict();
        Ok(())
    }
    fn evict(&self) {
        let mut s = self.inner.state.lock().unwrap();
        while s.used > self.inner.budget {
            let candidate = s
                .entries
                .iter()
                .filter(|(_, e)| e.pins == 0)
                .min_by_key(|(_, e)| e.last)
                .map(|(k, _)| k.clone());
            let Some(key) = candidate else { break };
            if let Some(e) = s.entries.remove(&key) {
                let _ = fs::remove_file(e.file);
                s.used = s.used.saturating_sub(e.len);
                s.stats.evictions += 1;
                s.stats.bytes = s.used;
            }
        }
    }
    pub fn stats(&self) -> Stats {
        let mut s = self.inner.state.lock().unwrap();
        s.stats.bytes = s.used;
        s.stats.clone()
    }
    pub fn inspect(&self) -> Vec<(String, u64)> {
        let s = self.inner.state.lock().unwrap();
        let mut v: Vec<_> = s.entries.iter().map(|(k, e)| (k.clone(), e.len)).collect();
        v.sort();
        v
    }
    pub fn verify(&self) -> (usize, usize) {
        let entries = self.inspect();
        let mut good = 0;
        let mut bad = 0;
        for (k, _) in entries {
            if read_segment(&segment_path(&self.inner.root, &k), &k)
                .map(|x| x.is_some())
                .unwrap_or(false)
            {
                good += 1
            } else {
                bad += 1
            }
        }
        (good, bad)
    }
    pub fn compact(&self) -> Result<usize> {
        let items = self.inspect();
        let mut removed = 0;
        for (k, _) in items {
            let path = segment_path(&self.inner.root, &k);
            if read_segment(&path, &k).map(|x| x.is_none()).unwrap_or(true) {
                let mut s = self.inner.state.lock().unwrap();
                if let Some(e) = s.entries.remove(&k) {
                    s.used = s.used.saturating_sub(e.len);
                    let _ = fs::remove_file(e.file);
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
    pub fn benchmark(&self, records: usize, columns: usize, rows: usize) -> Result<Benchmark> {
        let start = Instant::now();
        let mut hits = 0;
        let mut misses = 0;
        let mut recomputations = 0;
        let mut bytes = 0u64;
        for i in 0..records {
            let req = serde_json::json!({"record":i,"rows":rows,"columns":columns});
            let key = Self::key("benchmark", 1, &req);
            if let Some(r) = self.get(&key)? {
                hits += 1;
                bytes += encode(&r.record)?.len() as u64;
            } else {
                misses += 1;
                recomputations += 1;
                let cols = (0..columns)
                    .map(|c| Column {
                        name: format!("c{c}"),
                        data_type: "i64".into(),
                        values: (0..rows)
                            .map(|x| serde_json::json!(x as i64 + i as i64))
                            .collect(),
                    })
                    .collect();
                self.put(
                    &key,
                    &Record {
                        schema: "benchmark".into(),
                        version: 1,
                        columns: cols,
                    },
                )?;
            }
        }
        let elapsed = start.elapsed();
        let hits_per_sec = if elapsed.as_secs_f64() > 0.0 {
            hits as f64 / elapsed.as_secs_f64()
        } else {
            0.0
        };
        Ok(Benchmark {
            records,
            hits,
            misses,
            recomputations,
            bytes,
            elapsed_ms: elapsed.as_millis() as u64,
            throughput_per_sec: if elapsed.as_secs_f64() > 0.0 {
                records as f64 / elapsed.as_secs_f64()
            } else {
                0.0
            },
            hit_throughput_per_sec: hits_per_sec,
            memory_bytes: resident_memory_bytes(),
        })
    }
}
fn read_segment(path: &Path, key: &str) -> Result<Option<(Record, u64)>> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let len = f.metadata()?.len();
    if len < 20 {
        return Ok(None);
    }
    let mut header = [0u8; 20];
    f.read_exact(&mut header)?;
    if &header[..8] != MAGIC {
        return Ok(None);
    }
    let n = u64::from_be_bytes(header[8..16].try_into().unwrap()) as usize;
    if n > MAX_FRAME || len != 20 + n as u64 {
        return Ok(None);
    }
    let expected = u32::from_be_bytes(header[16..20].try_into().unwrap());
    let mut data = vec![0; n];
    f.read_exact(&mut data)?;
    if checksum(&data) != expected {
        return Ok(None);
    }
    let record: Record = serde_json::from_slice(&data)
        .map_err(|_| Error::Corrupt(format!("invalid record in {key}")))?;
    Ok(Some((record, len)))
}
#[derive(Clone, Debug, Serialize)]
pub struct Benchmark {
    pub records: usize,
    pub hits: usize,
    pub misses: usize,
    pub recomputations: usize,
    pub bytes: u64,
    pub elapsed_ms: u64,
    pub throughput_per_sec: f64,
    pub hit_throughput_per_sec: f64,
    pub memory_bytes: u64,
}

fn resident_memory_bytes() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("VmRSS:")
                    .and_then(|value| value.split_whitespace().next())
                    .and_then(|kib| kib.parse::<u64>().ok())
                    .map(|kib| kib.saturating_mul(1024))
            })
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    fn sample() -> Record {
        Record {
            schema: "features".into(),
            version: 2,
            columns: vec![Column {
                name: "x".into(),
                data_type: "i64".into(),
                values: vec![serde_json::json!(1), serde_json::json!(2)],
            }],
        }
    }
    #[test]
    fn canonical_keys_ignore_object_order() {
        let a = serde_json::json!({"z":1,"a":{"y":2,"x":3}});
        let b = serde_json::json!({"a":{"x":3,"y":2},"z":1});
        assert_eq!(cache_key("n", 1, &a), cache_key("n", 1, &b));
        assert_ne!(cache_key("n", 1, &a), cache_key("n", 2, &a));
    }
    #[test]
    fn recovers_and_isolates_truncated_and_bad_checksum() {
        let d = tempdir().unwrap();
        let c = Cache::open(d.path(), 1_000_000).unwrap();
        let k = cache_key("s", 1, &serde_json::json!(1));
        c.put(&k, &sample()).unwrap();
        let broken = cache_key("s", 1, &serde_json::json!(2));
        let p = segment_path(d.path(), &broken);
        fs::write(&p, b"CCACHE01\0\0").unwrap();
        let damaged = cache_key("s", 1, &serde_json::json!(3));
        c.put(&damaged, &sample()).unwrap();
        let p2 = segment_path(d.path(), &damaged);
        let mut bytes = fs::read(&p2).unwrap();
        *bytes.last_mut().unwrap() ^= 0xff;
        fs::write(p2, bytes).unwrap();
        drop(c);
        let reopened = Cache::open(d.path(), 1_000_000).unwrap();
        assert!(reopened.get(&k).unwrap().is_some());
        assert!(reopened.get(&broken).unwrap().is_none());
        assert!(reopened.get(&damaged).unwrap().is_none());
    }
    #[test]
    fn concurrent_readers_and_pinned_eviction() {
        let d = tempdir().unwrap();
        let c = Cache::open(d.path(), 1_000_000).unwrap();
        let k = cache_key("s", 1, &serde_json::json!(1));
        c.put(&k, &sample()).unwrap();
        let pinned = c.get(&k).unwrap().unwrap();
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let c = c.clone();
                let k = k.clone();
                std::thread::spawn(move || {
                    for _ in 0..100 {
                        assert!(c.get(&k).unwrap().is_some());
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap()
        }
        assert_eq!(pinned.record, sample());
        let d2 = tempdir().unwrap();
        let tight = Cache::open(d2.path(), 1).unwrap();
        let k2 = cache_key("s", 1, &serde_json::json!(2));
        tight.put(&k2, &sample()).unwrap();
        assert_eq!(tight.stats().evictions, 1);
    }
    #[test]
    fn benchmark_second_pass_is_cache_hit() {
        let d = tempdir().unwrap();
        let c = Cache::open(d.path(), 100_000_000).unwrap();
        c.benchmark(4, 2, 8).unwrap();
        let b = c.benchmark(4, 2, 8).unwrap();
        assert_eq!(b.hits, 4);
        assert_eq!(b.recomputations, 0);
    }
}
