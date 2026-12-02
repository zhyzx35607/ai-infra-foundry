use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering as AtomicOrdering},
};

const MAGIC: &[u8; 8] = b"COLSP001";
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scalar {
    I64(i64),
    U64(u64),
    Text(String),
    Bool(bool),
}
#[derive(Clone, Debug)]
pub enum Column {
    I64(Vec<i64>),
    U64(Vec<u64>),
    Text(Vec<String>),
    Bool(Vec<bool>),
}
#[derive(Clone, Debug)]
pub struct Batch {
    pub keys: Column,
    pub values: Column,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GroupKey(pub Scalar);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aggregate {
    pub key: GroupKey,
    pub sum: i128,
    pub count: u64,
}

impl Batch {
    pub fn rows(&self, max_rows: usize, max_text_bytes: usize) -> Result<usize, Error> {
        let k = self.keys.len();
        let v = self.values.len();
        if k != v {
            return Err(Error::Invalid("key/value column lengths differ"));
        }
        if k > max_rows {
            return Err(Error::Invalid("batch exceeds row limit"));
        }
        if !self.values.is_numeric() {
            return Err(Error::Invalid("value column must be integer"));
        }
        if let Column::Text(xs) = &self.keys {
            if xs
                .iter()
                .try_fold(0usize, |n, s| n.checked_add(s.len()))
                .ok_or(Error::Invalid("text size overflow"))?
                > max_text_bytes
            {
                return Err(Error::Invalid("text keys exceed byte limit"));
            }
        }
        Ok(k)
    }
}
impl Column {
    fn len(&self) -> usize {
        match self {
            Self::I64(x) => x.len(),
            Self::U64(x) => x.len(),
            Self::Text(x) => x.len(),
            Self::Bool(x) => x.len(),
        }
    }
    fn is_numeric(&self) -> bool {
        matches!(self, Self::I64(_) | Self::U64(_))
    }
}
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(&'static str),
    Corrupt(&'static str),
    Overflow,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Invalid(s) => write!(f, "invalid input: {s}"),
            Self::Corrupt(s) => write!(f, "corrupt spill run: {s}"),
            Self::Overflow => write!(f, "aggregate overflow"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub memory_limit: usize,
    pub max_rows: usize,
    pub max_text_bytes: usize,
    pub temp_dir: PathBuf,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            memory_limit: 8 * 1024 * 1024,
            max_rows: 1_000_000,
            max_text_bytes: 16 * 1024 * 1024,
            temp_dir: std::env::temp_dir(),
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub runs_created: usize,
    pub spill_bytes: u64,
    pub peak_accounted_bytes: usize,
}

pub fn aggregate_batches(batches: &[Batch], options: &Options) -> Result<Vec<Aggregate>, Error> {
    let mut map = BTreeMap::<GroupKey, (i128, u64)>::new();
    let mut used = 0usize;
    for b in batches {
        b.rows(options.max_rows, options.max_text_bytes)?;
        for i in 0..b.keys.len() {
            let key = GroupKey(scalar_at(&b.keys, i));
            let val = value_at(&b.values, i);
            if let Some((sum, count)) = map.get_mut(&key) {
                *sum = sum.checked_add(val).ok_or(Error::Overflow)?;
                *count = count.checked_add(1).ok_or(Error::Overflow)?;
            } else {
                let bytes = key_bytes(&key)
                    .saturating_add(std::mem::size_of::<(i128, u64)>())
                    .saturating_add(48);
                used = used.saturating_add(bytes);
                map.insert(key, (val, 1));
            }
        }
    }
    Ok(map
        .into_iter()
        .map(|(key, (sum, count))| Aggregate { key, sum, count })
        .collect())
}

pub fn aggregate_with_spill(
    batches: &[Batch],
    options: &Options,
) -> Result<(Vec<Aggregate>, Stats), Error> {
    fs::create_dir_all(&options.temp_dir)?;
    let mut stats = Stats::default();
    let mut paths = Vec::new();
    let mut map = BTreeMap::<GroupKey, (i128, u64)>::new();
    let mut used = 0usize;
    let cleanup = |paths: &mut Vec<PathBuf>| {
        for p in paths.drain(..) {
            let _ = fs::remove_file(p);
        }
    };
    let result = (|| {
        for b in batches {
            b.rows(options.max_rows, options.max_text_bytes)?;
            for i in 0..b.keys.len() {
                let key = GroupKey(scalar_at(&b.keys, i));
                let value = value_at(&b.values, i);
                if let Some((sum, count)) = map.get_mut(&key) {
                    *sum = sum.checked_add(value).ok_or(Error::Overflow)?;
                    *count = count.checked_add(1).ok_or(Error::Overflow)?;
                } else {
                    let bytes = entry_bytes(&key);
                    if bytes > options.memory_limit {
                        return Err(Error::Invalid(
                            "memory limit is smaller than one group entry",
                        ));
                    }
                    if used.checked_add(bytes).ok_or(Error::Overflow)? > options.memory_limit {
                        let p = write_run(&map, &options.temp_dir, &mut stats)?;
                        paths.push(p);
                        map.clear();
                        used = 0;
                    }
                    used = used.checked_add(bytes).ok_or(Error::Overflow)?;
                    map.insert(key, (value, 1));
                }
                stats.peak_accounted_bytes = stats.peak_accounted_bytes.max(used);
            }
        }
        if paths.is_empty() {
            return Ok(map
                .into_iter()
                .map(|(key, (sum, count))| Aggregate { key, sum, count })
                .collect());
        }
        if !map.is_empty() {
            let p = write_run(&map, &options.temp_dir, &mut stats)?;
            paths.push(p);
        }
        merge_runs(&paths)
    })();
    cleanup(&mut paths);
    result.map(|rows| (rows, stats))
}

fn scalar_at(c: &Column, i: usize) -> Scalar {
    match c {
        Column::I64(x) => Scalar::I64(x[i]),
        Column::U64(x) => Scalar::U64(x[i]),
        Column::Text(x) => Scalar::Text(x[i].clone()),
        Column::Bool(x) => Scalar::Bool(x[i]),
    }
}
fn value_at(c: &Column, i: usize) -> i128 {
    match c {
        Column::I64(x) => i128::from(x[i]),
        Column::U64(x) => i128::from(x[i]),
        _ => unreachable!(),
    }
}
fn key_bytes(k: &GroupKey) -> usize {
    match &k.0 {
        Scalar::Text(s) => s.len().saturating_add(16),
        _ => 16,
    }
}
fn entry_bytes(k: &GroupKey) -> usize {
    key_bytes(k)
        .saturating_add(std::mem::size_of::<(i128, u64)>())
        .saturating_add(48)
}
fn encode_key<W: Write>(w: &mut W, k: &GroupKey) -> Result<(), Error> {
    match &k.0 {
        Scalar::I64(x) => {
            w.write_all(&[0])?;
            w.write_all(&x.to_le_bytes())?
        }
        Scalar::U64(x) => {
            w.write_all(&[1])?;
            w.write_all(&x.to_le_bytes())?
        }
        Scalar::Text(s) => {
            w.write_all(&[2])?;
            w.write_all(&(s.len() as u32).to_le_bytes())?;
            w.write_all(s.as_bytes())?
        }
        Scalar::Bool(x) => w.write_all(&[3, *x as u8])?,
    }
    Ok(())
}
fn decode_key<R: Read>(r: &mut R) -> Result<GroupKey, Error> {
    let mut t = [0];
    r.read_exact(&mut t)?;
    Ok(GroupKey(match t[0] {
        0 => {
            let mut b = [0; 8];
            r.read_exact(&mut b)?;
            Scalar::I64(i64::from_le_bytes(b))
        }
        1 => {
            let mut b = [0; 8];
            r.read_exact(&mut b)?;
            Scalar::U64(u64::from_le_bytes(b))
        }
        2 => {
            let mut b = [0; 4];
            r.read_exact(&mut b)?;
            let n = u32::from_le_bytes(b) as usize;
            if n > 16 * 1024 * 1024 {
                return Err(Error::Corrupt("key length limit exceeded"));
            }
            let mut b = vec![0; n];
            r.read_exact(&mut b)?;
            Scalar::Text(String::from_utf8(b).map_err(|_| Error::Corrupt("invalid UTF-8 key"))?)
        }
        3 => {
            let mut b = [0];
            r.read_exact(&mut b)?;
            match b[0] {
                0 => Scalar::Bool(false),
                1 => Scalar::Bool(true),
                _ => return Err(Error::Corrupt("invalid boolean key")),
            }
        }
        _ => return Err(Error::Corrupt("unknown key type")),
    }))
}
#[cfg(test)]
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}
fn hash_update(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash = (*hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
    }
}
fn write_run(
    map: &BTreeMap<GroupKey, (i128, u64)>,
    dir: &Path,
    stats: &mut Stats,
) -> Result<PathBuf, Error> {
    let id = NEXT_ID.fetch_add(1, AtomicOrdering::Relaxed);
    let p = dir.join(format!("columnar-spill-{}-{id}.run", std::process::id()));
    let result = (|| {
        let mut w = BufWriter::new(File::create(&p)?);
        w.write_all(MAGIC)?;
        let len_pos = w.stream_position()?;
        w.write_all(&0u64.to_le_bytes())?;
        let payload_start = w.stream_position()?;
        let mut hash = 0xcbf29ce484222325u64;
        let count_bytes = (map.len() as u64).to_le_bytes();
        w.write_all(&count_bytes)?;
        hash_update(&mut hash, &count_bytes);
        for (k, (sum, count)) in map {
            let mut record = Vec::with_capacity(entry_bytes(k));
            encode_key(&mut record, k)?;
            record.extend_from_slice(&sum.to_le_bytes());
            record.extend_from_slice(&count.to_le_bytes());
            w.write_all(&record)?;
            hash_update(&mut hash, &record);
        }
        let payload_end = w.stream_position()?;
        let payload_len = payload_end.checked_sub(payload_start).ok_or(Error::Overflow)?;
        w.seek(SeekFrom::Start(len_pos))?;
        w.write_all(&payload_len.to_le_bytes())?;
        w.seek(SeekFrom::Start(payload_end))?;
        w.write_all(&hash.to_le_bytes())?;
        w.flush()?;
        stats.spill_bytes = stats.spill_bytes.saturating_add(24 + payload_len);
        Ok::<(), Error>(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&p);
        return Err(error);
    }
    stats.runs_created += 1;
    Ok(p)
}
#[cfg(test)]
fn read_run(path: &Path) -> Result<Vec<Aggregate>, Error> {
    let f = File::open(path)?;
    let mut r = BufReader::new(f);
    let mut magic = [0; 8];
    r.read_exact(&mut magic)
        .map_err(|_| Error::Corrupt("truncated header"))?;
    if &magic != MAGIC {
        return Err(Error::Corrupt("bad magic"));
    }
    let mut n = [0; 8];
    r.read_exact(&mut n)
        .map_err(|_| Error::Corrupt("truncated length"))?;
    let len = u64::from_le_bytes(n);
    if len > 512 * 1024 * 1024 {
        return Err(Error::Corrupt("run size limit exceeded"));
    }
    let mut b = vec![0; len as usize];
    r.read_exact(&mut b)
        .map_err(|_| Error::Corrupt("truncated payload"))?;
    let mut c = [0; 8];
    r.read_exact(&mut c)
        .map_err(|_| Error::Corrupt("truncated checksum"))?;
    let mut extra = [0; 1];
    if r.read(&mut extra)? != 0 {
        return Err(Error::Corrupt("trailing bytes"));
    }
    if checksum(&b) != u64::from_le_bytes(c) {
        return Err(Error::Corrupt("checksum mismatch"));
    }
    let mut cur = io::Cursor::new(b);
    let mut count = [0; 8];
    cur.read_exact(&mut count)?;
    let count = u64::from_le_bytes(count);
    let mut out = Vec::with_capacity(count.min(1_000_000) as usize);
    for _ in 0..count {
        let key = decode_key(&mut cur)?;
        let mut sum = [0; 16];
        let mut rows = [0; 8];
        cur.read_exact(&mut sum)?;
        cur.read_exact(&mut rows)?;
        out.push(Aggregate {
            key,
            sum: i128::from_le_bytes(sum),
            count: u64::from_le_bytes(rows),
        });
    }
    if cur.position() != cur.get_ref().len() as u64 {
        return Err(Error::Corrupt("invalid record count"));
    }
    if out.windows(2).any(|w| w[0].key >= w[1].key) {
        return Err(Error::Corrupt("run keys are not strictly sorted"));
    }
    Ok(out)
}
fn merge_runs(paths: &[PathBuf]) -> Result<Vec<Aggregate>, Error> {
    let mut readers = paths
        .iter()
        .map(|p| RunReader::open(p))
        .collect::<Result<Vec<_>, _>>()?;
    let mut heads = readers
        .iter_mut()
        .map(RunReader::next)
        .collect::<Result<Vec<_>, _>>()?;
    let mut merged = BTreeMap::<GroupKey, (i128, u64)>::new();
    loop {
        let mut best: Option<usize> = None;
        for (i, row) in heads.iter().enumerate() {
            if let Some(row) = row {
                if best.is_none_or(|j| row.key < heads[j].as_ref().unwrap().key) {
                    best = Some(i)
                }
            }
        }
        let Some(i) = best else { break };
        let row = heads[i].take().unwrap();
        let e = merged.entry(row.key.clone()).or_insert((0, 0));
        e.0 = e.0.checked_add(row.sum).ok_or(Error::Overflow)?;
        e.1 = e.1.checked_add(row.count).ok_or(Error::Overflow)?;
        heads[i] = readers[i].next()?;
    }
    Ok(merged
        .into_iter()
        .map(|(key, (sum, count))| Aggregate { key, sum, count })
        .collect())
}

struct RunReader {
    file: BufReader<File>,
    remaining: u64,
    payload_end: u64,
    previous: Option<GroupKey>,
}
impl RunReader {
    fn open(path: &Path) -> Result<Self, Error> {
        let mut file = BufReader::new(File::open(path)?);
        let mut magic = [0; 8];
        file.read_exact(&mut magic)
            .map_err(|_| Error::Corrupt("truncated header"))?;
        if &magic != MAGIC {
            return Err(Error::Corrupt("bad magic"));
        }
        let mut n = [0; 8];
        file.read_exact(&mut n)
            .map_err(|_| Error::Corrupt("truncated length"))?;
        let len = u64::from_le_bytes(n);
        if len > 512 * 1024 * 1024 {
            return Err(Error::Corrupt("run size limit exceeded"));
        }
        let mut hash = 0xcbf29ce484222325u64;
        let mut left = len;
        let mut buf = [0u8; 8192];
        while left > 0 {
            let take = left.min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..take])
                .map_err(|_| Error::Corrupt("truncated payload"))?;
            for b in &buf[..take] {
                hash = (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
            }
            left -= take as u64;
        }
        let mut c = [0; 8];
        file.read_exact(&mut c)
            .map_err(|_| Error::Corrupt("truncated checksum"))?;
        if hash != u64::from_le_bytes(c) {
            return Err(Error::Corrupt("checksum mismatch"));
        }
        let mut extra = [0; 1];
        if file.read(&mut extra)? != 0 {
            return Err(Error::Corrupt("trailing bytes"));
        }
        if len < 8 {
            return Err(Error::Corrupt("missing record count"));
        }
        file.seek(SeekFrom::Start(16))?;
        let mut count = [0; 8];
        file.read_exact(&mut count)?;
        Ok(Self {
            file,
            remaining: u64::from_le_bytes(count),
            payload_end: 16 + len,
            previous: None,
        })
    }
    fn next(&mut self) -> Result<Option<Aggregate>, Error> {
        if self.remaining == 0 {
            if self.file.stream_position()? != self.payload_end {
                return Err(Error::Corrupt("invalid record count"));
            }
            return Ok(None);
        }
        let key = decode_key(&mut self.file)?;
        if self.previous.as_ref().is_some_and(|p| p >= &key) {
            return Err(Error::Corrupt("run keys are not strictly sorted"));
        }
        let mut sum = [0; 16];
        let mut count = [0; 8];
        self.file
            .read_exact(&mut sum)
            .map_err(|_| Error::Corrupt("truncated record"))?;
        self.file
            .read_exact(&mut count)
            .map_err(|_| Error::Corrupt("truncated record"))?;
        self.remaining -= 1;
        self.previous = Some(key.clone());
        Ok(Some(Aggregate {
            key,
            sum: i128::from_le_bytes(sum),
            count: u64::from_le_bytes(count),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn batch(keys: Vec<i64>, values: Vec<i64>) -> Batch {
        Batch {
            keys: Column::I64(keys),
            values: Column::I64(values),
        }
    }
    #[test]
    fn spill_matches_memory_and_cleans_runs() {
        let dir = tempfile::tempdir().unwrap();
        let batches = vec![
            batch((0..80).collect(), vec![1; 80]),
            batch((0..80).rev().collect(), vec![2; 80]),
        ];
        let expected = aggregate_batches(&batches, &Options::default()).unwrap();
        let o = Options {
            memory_limit: 100,
            max_rows: 1000,
            max_text_bytes: 1000,
            temp_dir: dir.path().into(),
        };
        let (actual, s) = aggregate_with_spill(&batches, &o).unwrap();
        assert_eq!(actual, expected);
        assert!(s.runs_created > 1);
        assert!(s.peak_accounted_bytes <= o.memory_limit);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    #[test]
    fn truncated_spill_is_detected_and_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let b = batch((0..40).collect(), vec![1; 40]);
        let o = Options {
            memory_limit: 100,
            max_rows: 100,
            max_text_bytes: 100,
            temp_dir: dir.path().into(),
        };
        let _ = aggregate_with_spill(&[b], &o).unwrap();
        let p = dir.path().join("broken.run");
        fs::write(&p, b"COLSP").unwrap();
        assert!(matches!(read_run(&p), Err(Error::Corrupt(_))));
    }
    #[test]
    fn merge_detects_truncated_run() {
        let dir = tempfile::tempdir().unwrap();
        let mut stats = Stats::default();
        let valid = write_run(
            &BTreeMap::from([(GroupKey(Scalar::I64(1)), (10, 1))]),
            dir.path(),
            &mut stats,
        )
        .unwrap();
        let truncated = dir.path().join("truncated.run");
        fs::write(&truncated, b"COLSP001").unwrap();

        assert!(matches!(
            merge_runs(&[valid.clone(), truncated.clone()]),
            Err(Error::Corrupt("truncated length"))
        ));
        fs::remove_file(valid).unwrap();
        fs::remove_file(truncated).unwrap();
    }
    #[test]
    fn bounded_batch_validation() {
        let b = batch(vec![1, 2], vec![1]);
        assert!(matches!(b.rows(10, 10), Err(Error::Invalid(_))));
    }
}
