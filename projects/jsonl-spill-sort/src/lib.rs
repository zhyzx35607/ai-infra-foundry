use serde_json::Value;
use std::cmp::Ordering;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub enum KeyType {
    String,
    Number,
    Bool,
}
#[derive(Clone, Copy, Debug)]
pub enum NullPolicy {
    First,
    Last,
}
#[derive(Clone, Copy, Debug)]
pub enum MalformedPolicy {
    Error,
    Skip,
}

#[derive(Clone, Debug)]
pub struct SortOptions {
    pub key: String,
    pub key_type: KeyType,
    pub memory_limit: usize,
    pub max_record_bytes: usize,
    pub temp_disk_limit: u64,
    pub fan_in: usize,
    pub null_policy: NullPolicy,
    pub malformed_policy: MalformedPolicy,
    pub temp_dir: PathBuf,
}
impl Default for SortOptions {
    fn default() -> Self {
        Self {
            key: "".into(),
            key_type: KeyType::String,
            memory_limit: 8 * 1024 * 1024,
            max_record_bytes: 1024 * 1024,
            temp_disk_limit: 1024 * 1024 * 1024,
            fan_in: 32,
            null_policy: NullPolicy::Last,
            malformed_policy: MalformedPolicy::Error,
            temp_dir: std::env::temp_dir(),
        }
    }
}
#[derive(Debug, Default, Clone)]
pub struct SortStats {
    pub input_records: u64,
    pub output_records: u64,
    pub skipped_records: u64,
    pub runs_created: u64,
    pub merge_passes: u64,
    pub spill_bytes: u64,
    pub peak_buffered_bytes: usize,
    pub checksum: u64,
}
#[derive(Debug)]
pub enum SortError {
    Io(io::Error),
    Json(serde_json::Error),
    Invalid(String),
}
impl std::fmt::Display for SortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json(e) => write!(f, "{e}"),
            Self::Invalid(s) => write!(f, "{s}"),
        }
    }
}
impl std::error::Error for SortError {}
impl From<io::Error> for SortError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for SortError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

#[derive(Clone, Debug)]
enum Key {
    Null,
    Str(String),
    Num(f64),
    Bool(bool),
}
#[derive(Clone, Debug)]
struct Record {
    key: Key,
    seq: u64,
    raw: Vec<u8>,
}
fn extract(v: &Value, path: &str, ty: KeyType) -> Result<Key, String> {
    let mut cur = v;
    if !path.is_empty() {
        for p in path.split('.') {
            cur = cur.get(p).unwrap_or(&Value::Null);
        }
    }
    if cur.is_null() {
        return Ok(Key::Null);
    }
    match ty {
        KeyType::String => cur
            .as_str()
            .map(|s| Key::Str(s.to_owned()))
            .ok_or_else(|| format!("key {path} is not a string")),
        KeyType::Number => cur
            .as_f64()
            .filter(|n| n.is_finite())
            .map(Key::Num)
            .ok_or_else(|| format!("key {path} is not a finite number")),
        KeyType::Bool => cur
            .as_bool()
            .map(Key::Bool)
            .ok_or_else(|| format!("key {path} is not a boolean")),
    }
}
fn cmp_key(a: &Key, b: &Key, nulls: NullPolicy) -> Ordering {
    match (a, b) {
        (Key::Null, Key::Null) => Ordering::Equal,
        (Key::Null, _) => {
            if matches!(nulls, NullPolicy::First) {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (_, Key::Null) => {
            if matches!(nulls, NullPolicy::First) {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (Key::Str(a), Key::Str(b)) => a.cmp(b),
        (Key::Num(a), Key::Num(b)) => a.total_cmp(b),
        (Key::Bool(a), Key::Bool(b)) => a.cmp(b),
        _ => Ordering::Equal,
    }
}
fn encode(r: &Record) -> Vec<u8> {
    let mut b = Vec::with_capacity(r.raw.len() + 32);
    b.extend_from_slice(&r.seq.to_le_bytes());
    let k = match &r.key {
        Key::Null => "n".to_string(),
        Key::Str(x) => format!("s{}:{x}", x.len()),
        Key::Num(x) => format!("d{x}"),
        Key::Bool(x) => format!("b{x}"),
    };
    b.extend_from_slice(&(k.len() as u32).to_le_bytes());
    b.extend_from_slice(k.as_bytes());
    b.extend_from_slice(&(r.raw.len() as u64).to_le_bytes());
    b.extend_from_slice(&r.raw);
    b
}
fn write_record(w: &mut impl Write, r: &Record) -> io::Result<usize> {
    let b = encode(r);
    let n = b.len();
    w.write_all(&(n as u64).to_le_bytes())?;
    w.write_all(&b)?;
    Ok(n + 8)
}
fn read_record(r: &mut impl Read, ty: KeyType, path: &str) -> io::Result<Option<Record>> {
    let mut n = [0; 8];
    match r.read_exact(&mut n) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u64::from_le_bytes(n) as usize;
    let mut b = vec![0; n];
    r.read_exact(&mut b)?;
    if b.len() < 20 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "short run record",
        ));
    }
    let seq = u64::from_le_bytes(b[..8].try_into().unwrap());
    let kl = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    if b.len() < 12 + kl + 8 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short key"));
    }
    let ks = std::str::from_utf8(&b[12..12 + kl])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid key"))?;
    let rl = u64::from_le_bytes(b[12 + kl..20 + kl].try_into().unwrap()) as usize;
    if b.len() != 20 + kl + rl {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad raw length"));
    }
    let raw = b[20 + kl..].to_vec();
    let key = match ks.as_bytes().first() {
        Some(b'n') => Key::Null,
        Some(b's') => {
            let (len, value) = ks[1..]
                .split_once(':')
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad string key"))?;
            if len.parse::<usize>().ok() != Some(value.len()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "bad string key length",
                ));
            }
            Key::Str(value.to_string())
        }
        Some(b'd') => Key::Num(
            ks[1..]
                .parse()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad numeric key"))?,
        ),
        Some(b'b') => Key::Bool(&ks[1..] == "true"),
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "bad key tag")),
    };
    let _ = (ty, path);
    Ok(Some(Record { key, seq, raw }))
}
fn run_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!(
        "jsonl-spill-{}-{id}-{}.run",
        std::process::id(),
        RUN_NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
}
static RUN_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
struct RunGuard {
    dir: PathBuf,
    prefix: String,
}
impl RunGuard {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            prefix: format!("jsonl-spill-{}-", std::process::id()),
        }
    }
}
impl Drop for RunGuard {
    fn drop(&mut self) {
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().starts_with(&self.prefix)
                    && e.path().extension().is_some_and(|x| x == "run")
                {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }
}
fn hash_update(h: &mut u64, b: &[u8]) {
    for x in b {
        *h ^= *x as u64;
        *h = h.wrapping_mul(0x100000001b3)
    }
}
pub fn sort_jsonl(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    opts: &SortOptions,
) -> Result<SortStats, SortError> {
    if opts.memory_limit == 0 || opts.max_record_bytes == 0 || opts.fan_in < 2 {
        return Err(SortError::Invalid(
            "memory, record limit, and fan-in must be positive (fan-in >= 2)".into(),
        ));
    }
    fs::create_dir_all(&opts.temp_dir)?;
    let _guard = RunGuard::new(opts.temp_dir.clone());
    let mut stats = SortStats::default();
    let mut runs = Vec::new();
    let mut batch = Vec::<Record>::new();
    let mut used = 0usize;
    let mut disk = 0u64;
    let mut seq = 0u64;
    let file = File::open(input)?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        // `take` bounds allocation even when a hostile or corrupt line has no newline.
        let mut limited = (&mut reader).take(opts.max_record_bytes as u64 + 1);
        let n = limited.read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        stats.input_records += 1;
        if line.len() > opts.max_record_bytes {
            match opts.malformed_policy {
                MalformedPolicy::Skip => {
                    stats.skipped_records += 1;
                    continue;
                }
                MalformedPolicy::Error => {
                    return Err(SortError::Invalid(format!(
                        "record {} exceeds maximum {} bytes",
                        stats.input_records, opts.max_record_bytes
                    )))
                }
            }
        }
        let parsed = serde_json::from_slice::<Value>(&line);
        let value = match parsed {
            Ok(v) => v,
            Err(e) => match opts.malformed_policy {
                MalformedPolicy::Skip => {
                    stats.skipped_records += 1;
                    continue;
                }
                MalformedPolicy::Error => return Err(SortError::Json(e)),
            },
        };
        let key = match extract(&value, &opts.key, opts.key_type) {
            Ok(k) => k,
            Err(e) => match opts.malformed_policy {
                MalformedPolicy::Skip => {
                    stats.skipped_records += 1;
                    continue;
                }
                MalformedPolicy::Error => {
                    return Err(SortError::Invalid(format!(
                        "record {}: {e}",
                        stats.input_records
                    )))
                }
            },
        };
        let rec = Record {
            key,
            seq,
            raw: line.clone(),
        };
        seq += 1;
        let sz = rec.raw.len() + 64;
        if sz > opts.memory_limit {
            return Err(SortError::Invalid(format!(
                "record {} exceeds memory budget once buffered",
                stats.input_records
            )));
        }
        if !batch.is_empty() && used + sz > opts.memory_limit {
            flush(&mut batch, &mut runs, &mut disk, &mut stats, opts)?;
            used = 0
        }
        used += sz;
        stats.peak_buffered_bytes = stats.peak_buffered_bytes.max(used);
        batch.push(rec);
        if used >= opts.memory_limit {
            flush(&mut batch, &mut runs, &mut disk, &mut stats, opts)?;
            used = 0
        }
    }
    if !batch.is_empty() {
        flush(&mut batch, &mut runs, &mut disk, &mut stats, opts)?;
    }
    if runs.is_empty() {
        File::create(output)?;
        return Ok(stats);
    }
    while runs.len() > opts.fan_in {
        stats.merge_passes += 1;
        let mut next = Vec::new();
        for chunk in runs.chunks(opts.fan_in) {
            if chunk.len() == 1 {
                next.push(chunk[0].clone());
                continue;
            }
            let p = run_path(&opts.temp_dir, stats.runs_created + 1);
            let live = runs
                .iter()
                .map(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                .sum::<u64>();
            let replaced = chunk
                .iter()
                .map(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                .sum::<u64>();
            let size = merge_group(chunk, &p, opts)?;
            if live.saturating_add(size) > opts.temp_disk_limit {
                let _ = fs::remove_file(&p);
                return Err(SortError::Invalid("temporary disk limit exceeded".into()));
            }
            disk = disk.saturating_sub(replaced).saturating_add(size);
            stats.spill_bytes += size;
            stats.runs_created += 1;
            for old in chunk {
                let _ = fs::remove_file(old);
            }
            next.push(p);
        }
        runs = next;
    }
    let out = File::create(output)?;
    let mut writer = BufWriter::new(out);
    merge_to_output(&runs, &mut writer, opts, &mut stats)?;
    writer.flush()?;
    for p in runs {
        let _ = fs::remove_file(p);
    }
    Ok(stats)
}
fn flush(
    batch: &mut Vec<Record>,
    runs: &mut Vec<PathBuf>,
    disk: &mut u64,
    stats: &mut SortStats,
    opts: &SortOptions,
) -> Result<(), SortError> {
    batch.sort_by(|a, b| cmp_key(&a.key, &b.key, opts.null_policy).then(a.seq.cmp(&b.seq)));
    let p = run_path(&opts.temp_dir, stats.runs_created + 1);
    let mut w = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(&p)?);
    let mut bytes = 0u64;
    for r in batch.iter() {
        bytes += write_record(&mut w, r)? as u64;
    }
    w.flush()?;
    if disk.saturating_add(bytes) > opts.temp_disk_limit {
        let _ = fs::remove_file(p);
        return Err(SortError::Invalid("temporary disk limit exceeded".into()));
    }
    *disk = disk.saturating_add(bytes);
    stats.spill_bytes += bytes;
    stats.runs_created += 1;
    runs.push(p);
    batch.clear();
    Ok(())
}
fn merge_group(paths: &[PathBuf], out: &Path, opts: &SortOptions) -> Result<u64, SortError> {
    let mut files: Vec<BufReader<File>> = paths
        .iter()
        .map(|p| File::open(p).map(BufReader::new))
        .collect::<io::Result<_>>()?;
    let mut heads: Vec<Option<Record>> = files
        .iter_mut()
        .map(|f| read_record(f, opts.key_type, &opts.key))
        .collect::<io::Result<_>>()?;
    let mut w = BufWriter::new(File::create(out)?);
    let mut total = 0;
    loop {
        let best = (0..heads.len())
            .filter(|&i| heads[i].is_some())
            .min_by(|&a, &b| {
                let x = heads[a].as_ref().unwrap();
                let y = heads[b].as_ref().unwrap();
                cmp_key(&x.key, &y.key, opts.null_policy).then(x.seq.cmp(&y.seq))
            });
        let Some(i) = best else { break };
        let r = heads[i].take().unwrap();
        total += write_record(&mut w, &r)? as u64;
        heads[i] = read_record(&mut files[i], opts.key_type, &opts.key)?;
    }
    w.flush()?;
    Ok(total)
}
fn merge_to_output(
    paths: &[PathBuf],
    w: &mut impl Write,
    opts: &SortOptions,
    stats: &mut SortStats,
) -> Result<(), SortError> {
    let mut files: Vec<BufReader<File>> = paths
        .iter()
        .map(|p| File::open(p).map(BufReader::new))
        .collect::<io::Result<_>>()?;
    let mut heads: Vec<Option<Record>> = files
        .iter_mut()
        .map(|f| read_record(f, opts.key_type, &opts.key))
        .collect::<io::Result<_>>()?;
    loop {
        let best = (0..heads.len())
            .filter(|&i| heads[i].is_some())
            .min_by(|&a, &b| {
                let x = heads[a].as_ref().unwrap();
                let y = heads[b].as_ref().unwrap();
                cmp_key(&x.key, &y.key, opts.null_policy).then(x.seq.cmp(&y.seq))
            });
        let Some(i) = best else { break };
        let r = heads[i].take().unwrap();
        w.write_all(&r.raw)?;
        stats.output_records += 1;
        hash_update(&mut stats.checksum, &r.raw);
        heads[i] = read_record(&mut files[i], opts.key_type, &opts.key)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn spills_stably_merges_and_preserves_records() {
        let d = tempfile::tempdir().unwrap();
        let input = d.path().join("in");
        let out = d.path().join("out");
        let mut f = File::create(&input).unwrap();
        for i in 0..101 {
            writeln!(f, "{{\"k\":{},\"i\":{i}}}", i % 7).unwrap()
        }
        let o = SortOptions {
            key: "k".into(),
            key_type: KeyType::Number,
            memory_limit: 180,
            max_record_bytes: 128,
            fan_in: 3,
            temp_dir: d.path().into(),
            ..SortOptions::default()
        };
        let s = sort_jsonl(&input, &out, &o).unwrap();
        assert!(s.runs_created > 3);
        assert!(s.peak_buffered_bytes <= 180 + 128 + 64);
        let lines = std::fs::read_to_string(&out).unwrap();
        let vals: Vec<Value> = lines
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(vals.len(), 101);
        assert!(vals
            .windows(2)
            .all(|w| w[0]["k"].as_i64().unwrap() <= w[1]["k"].as_i64().unwrap()));
        for k in 0..7 {
            let got: Vec<_> = vals
                .iter()
                .filter(|v| v["k"] == k)
                .map(|v| v["i"].as_i64().unwrap())
                .collect();
            let want: Vec<_> = (0..101).filter(|i| i % 7 == k).collect();
            assert_eq!(got, want)
        }
        let out2 = d.path().join("out2");
        let s2 = sort_jsonl(&input, &out2, &o).unwrap();
        assert_eq!(s.checksum, s2.checksum);
        assert_eq!(std::fs::read(out).unwrap(), std::fs::read(out2).unwrap());
    }
    #[test]
    fn null_policy_and_malformed_skip_are_explicit() {
        let d = tempfile::tempdir().unwrap();
        let i = d.path().join("i");
        let o = d.path().join("o");
        std::fs::write(&i, b"{\"k\":2}\nnot-json\n{\"x\":1}\n{\"k\":1}\n").unwrap();
        let x = SortOptions {
            key: "k".into(),
            key_type: KeyType::Number,
            malformed_policy: MalformedPolicy::Skip,
            null_policy: NullPolicy::First,
            temp_dir: d.path().into(),
            ..SortOptions::default()
        };
        let s = sort_jsonl(&i, &o, &x).unwrap();
        assert_eq!(s.skipped_records, 1);
        let got = std::fs::read_to_string(o).unwrap();
        assert!(got.starts_with("{\"x\":1}"));
    }
}
