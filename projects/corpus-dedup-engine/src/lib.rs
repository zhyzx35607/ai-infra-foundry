//! Bounded-memory JSONL deduplication using deterministic shingling, MinHash and LSH.
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShingleMode {
    Tokens,
    Characters,
}
#[derive(Clone, Debug)]
pub struct Options {
    pub text_field: String,
    pub shingle_mode: ShingleMode,
    pub shingle_size: usize,
    pub min_similarity: f64,
    pub min_hashes: usize,
    pub bands: usize,
    pub seed: u64,
    pub max_record_bytes: usize,
    pub memory_limit_bytes: usize,
    pub temp_dir: PathBuf,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            text_field: "text".into(),
            shingle_mode: ShingleMode::Tokens,
            shingle_size: 3,
            min_similarity: 0.8,
            min_hashes: 64,
            bands: 16,
            seed: 0,
            max_record_bytes: 1024 * 1024,
            memory_limit_bytes: 64 * 1024 * 1024,
            temp_dir: std::env::temp_dir(),
        }
    }
}
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub input_records: u64,
    pub unique_records: u64,
    pub duplicate_records: u64,
    pub candidate_pairs: u64,
    pub peak_buffered_bytes: usize,
}
#[derive(Clone, Debug, PartialEq)]
pub struct MatchEvidence {
    pub left_record_id: u64,
    pub right_record_id: u64,
    pub similarity: f64,
    pub exact: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Cluster {
    pub representative_id: u64,
    pub representative_text: String,
    pub members: Vec<u64>,
    pub evidence: Vec<MatchEvidence>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ResultSet {
    pub stats: Stats,
    pub clusters: Vec<Cluster>,
}
#[derive(Debug)]
pub enum DedupError {
    Io(io::Error),
    Json(serde_json::Error),
    Invalid(String),
    Oversized { line: u64, limit: usize },
}
impl std::fmt::Display for DedupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json(e) => write!(f, "{e}"),
            Self::Invalid(e) => write!(f, "{e}"),
            Self::Oversized { line, limit } => write!(f, "record {line} exceeds {limit} bytes"),
        }
    }
}
impl std::error::Error for DedupError {}
impl From<io::Error> for DedupError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for DedupError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

#[derive(Clone)]
struct Meta {
    offset: u64,
    length: u32,
    shingles: BTreeSet<String>,
    shingle_bytes: u64,
}
fn validate(o: &Options) -> Result<(), DedupError> {
    if o.shingle_size == 0 {
        return Err(DedupError::Invalid("shingle size must be positive".into()));
    }
    if o.text_field.is_empty() || o.text_field.split('.').any(str::is_empty) {
        return Err(DedupError::Invalid(
            "text field path must contain non-empty path segments".into(),
        ));
    }
    if o.min_hashes == 0 || o.bands == 0 || !o.min_hashes.is_multiple_of(o.bands) {
        return Err(DedupError::Invalid(
            "min-hashes must be positive and divisible by bands".into(),
        ));
    }
    if !(0.0..=1.0).contains(&o.min_similarity) {
        return Err(DedupError::Invalid(
            "similarity must be between 0 and 1".into(),
        ));
    }
    if o.max_record_bytes == 0
        || o.max_record_bytes > u32::MAX as usize
        || o.memory_limit_bytes < 1024
    {
        return Err(DedupError::Invalid(
            "record limit must fit storage and memory limit must be at least 1024 bytes".into(),
        ));
    }
    // Check the bounded input line and its parsed, canonicalized, shingle, and signature workspace
    // before allocating record buffers.
    if working_floor(o) > o.memory_limit_bytes {
        return Err(DedupError::Invalid(
            "memory limit cannot accommodate configured record and signature buffers".into(),
        ));
    }
    Ok(())
}
fn working_floor(o: &Options) -> usize {
    // Leave room for the bounded line, extracted/canonical string copies, worst-case token
    // references, one shingle temp, the reader buffer, and the MinHash signature.
    o.max_record_bytes
        .saturating_mul(16)
        .saturating_add(o.min_hashes.saturating_mul(16))
        .saturating_add(12_288)
}
fn canonical(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}
fn shingles(
    text: &str,
    o: &Options,
    max_bytes: usize,
) -> Result<(BTreeSet<String>, usize), DedupError> {
    match o.shingle_mode {
        ShingleMode::Tokens => {
            let v: Vec<_> = text.split_whitespace().collect();
            if v.len() < o.shingle_size {
                if v.is_empty() {
                    return Ok((BTreeSet::new(), 0));
                }
                let item = v.join(" ");
                let cost = item.len().saturating_add(96);
                if cost > max_bytes {
                    return Err(DedupError::Invalid(
                        "record shingles exceed configured memory limit".into(),
                    ));
                }
                return Ok(([item].into_iter().collect(), cost));
            }
            let mut out = BTreeSet::new();
            let mut used = 0usize;
            for window in v.windows(o.shingle_size) {
                let item = window.join(" ");
                if !out.contains(&item) {
                    let cost = item.len().saturating_add(96);
                    if used.saturating_add(cost) > max_bytes {
                        return Err(DedupError::Invalid(
                            "record shingles exceed configured memory limit".into(),
                        ));
                    }
                    used += cost;
                    out.insert(item);
                }
            }
            Ok((out, used))
        }
        ShingleMode::Characters => {
            let v: Vec<_> = text.chars().collect();
            if v.len() < o.shingle_size {
                if v.is_empty() {
                    return Ok((BTreeSet::new(), 0));
                }
                let item = text.to_owned();
                let cost = item.len().saturating_add(96);
                if cost > max_bytes {
                    return Err(DedupError::Invalid(
                        "record shingles exceed configured memory limit".into(),
                    ));
                }
                return Ok(([item].into_iter().collect(), cost));
            }
            let mut out = BTreeSet::new();
            let mut used = 0usize;
            for window in v.windows(o.shingle_size) {
                let item: String = window.iter().collect();
                if !out.contains(&item) {
                    let cost = item.len().saturating_add(96);
                    if used.saturating_add(cost) > max_bytes {
                        return Err(DedupError::Invalid(
                            "record shingles exceed configured memory limit".into(),
                        ));
                    }
                    used += cost;
                    out.insert(item);
                }
            }
            Ok((out, used))
        }
    }
}
fn hash64(seed: u64, data: &[u8]) -> u64 {
    let mut h = Sha256::new();
    h.update(seed.to_le_bytes());
    h.update(data);
    u64::from_le_bytes(h.finalize()[..8].try_into().expect("digest prefix"))
}
fn signature(sh: &BTreeSet<String>, o: &Options) -> Vec<u64> {
    (0..o.min_hashes)
        .map(|i| {
            sh.iter()
                .map(|x| hash64(o.seed.wrapping_add(i as u64), x.as_bytes()))
                .min()
                .unwrap_or(u64::MAX)
        })
        .collect()
}
fn similarity(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let n = a.intersection(b).count();
    n as f64 / (a.len() + b.len() - n) as f64
}
struct FieldSeed<'a> {
    path: &'a [&'a str],
}
impl<'de> DeserializeSeed<'de> for FieldSeed<'_> {
    type Value = Option<String>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        if let Some((key, rest)) = self.path.split_first() {
            deserializer.deserialize_map(FieldVisitor { key, rest })
        } else {
            String::deserialize(deserializer).map(Some)
        }
    }
}
struct FieldVisitor<'a> {
    key: &'a str,
    rest: &'a [&'a str],
}
impl<'de> Visitor<'de> for FieldVisitor<'_> {
    type Value = Option<String>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object containing the configured text field")
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut found = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == self.key {
                found = map.next_value_seed(FieldSeed { path: self.rest })?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(found)
    }
}
fn extract_text(line: &[u8], field: &str) -> Result<Option<String>, DedupError> {
    let path = field.split('.').collect::<Vec<_>>();
    let mut deserializer = serde_json::Deserializer::from_slice(line);
    let text = FieldSeed { path: &path }.deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(text)
}
fn temp_path(dir: &Path, tag: &str) -> PathBuf {
    dir.join(format!(
        "corpus-dedup-{tag}-{}-{}.tmp",
        std::process::id(),
        TEMP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
}
static TEMP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn create_temp(dir: &Path, tag: &str) -> io::Result<(PathBuf, File)> {
    let p = temp_path(dir, tag);
    let f = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&p)?;
    Ok((p, f))
}
#[derive(Default)]
struct TempFiles(Vec<PathBuf>);
impl TempFiles {
    fn create(&mut self, dir: &Path, tag: &str) -> io::Result<File> {
        let (path, file) = create_temp(dir, tag)?;
        self.0.push(path);
        Ok(file)
    }

    fn remove(&mut self, path: &Path) {
        let _ = std::fs::remove_file(path);
        self.0.retain(|registered| registered != path);
    }
}
impl Drop for TempFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}
fn bounded_line<R: BufRead>(r: &mut R, out: &mut Vec<u8>, limit: usize) -> io::Result<usize> {
    loop {
        let b = r.fill_buf()?;
        if b.is_empty() {
            return Ok(out.len());
        }
        let n = b
            .iter()
            .position(|x| *x == b'\n')
            .map_or(b.len(), |i| i + 1);
        let room = limit.saturating_sub(out.len());
        let take = n.min(room);
        out.extend_from_slice(&b[..take]);
        r.consume(n);
        if take < n || out.last() == Some(&b'\n') || out.len() >= limit {
            return Ok(out.len());
        }
    }
}
fn write_meta(f: &mut File, m: &Meta) -> io::Result<u64> {
    let pos = f.seek(SeekFrom::End(0))?;
    f.write_all(&m.offset.to_le_bytes())?;
    f.write_all(&m.length.to_le_bytes())?;
    f.write_all(&m.shingle_bytes.to_le_bytes())?;
    let n = m.shingles.len() as u32;
    f.write_all(&n.to_le_bytes())?;
    for s in &m.shingles {
        let b = s.as_bytes();
        f.write_all(&(b.len() as u32).to_le_bytes())?;
        f.write_all(b)?;
    }
    Ok(pos)
}
fn read_meta(f: &mut File, offsets: &mut File, id: u64) -> io::Result<Meta> {
    offsets.seek(SeekFrom::Start(id * 8))?;
    let mut b = [0; 8];
    offsets.read_exact(&mut b)?;
    let pos = u64::from_le_bytes(b);
    f.seek(SeekFrom::Start(pos))?;
    f.read_exact(&mut b)?;
    let offset = u64::from_le_bytes(b);
    f.read_exact(&mut b[..4])?;
    let length = u32::from_le_bytes(b[..4].try_into().unwrap());
    let mut shingle_buf = [0; 8];
    f.read_exact(&mut shingle_buf)?;
    let shingle_bytes = u64::from_le_bytes(shingle_buf);
    f.read_exact(&mut b[..4])?;
    let n = u32::from_le_bytes(b[..4].try_into().unwrap());
    let mut sh = BTreeSet::new();
    for _ in 0..n {
        f.read_exact(&mut b[..4])?;
        let len = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
        let mut s = vec![0; len];
        f.read_exact(&mut s)?;
        let shingle = String::from_utf8(s)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid stored shingle"))?;
        sh.insert(shingle);
    }
    Ok(Meta {
        offset,
        length,
        shingles: sh,
        shingle_bytes,
    })
}
fn read_meta_shingle_bytes(f: &mut File, offsets: &mut File, id: u64) -> io::Result<u64> {
    offsets.seek(SeekFrom::Start(id * 8))?;
    let mut b = [0; 8];
    offsets.read_exact(&mut b)?;
    f.seek(SeekFrom::Start(u64::from_le_bytes(b) + 12))?;
    let mut bytes = [0; 8];
    f.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}
fn read_edge(f: &mut File) -> io::Result<Option<(u64, u64, bool)>> {
    let mut e = [0u8; 17];
    match f.read(&mut e[..1])? {
        0 => Ok(None),
        1 => {
            f.read_exact(&mut e[1..])?;
            Ok(Some((
                u64::from_le_bytes(e[..8].try_into().unwrap()),
                u64::from_le_bytes(e[8..16].try_into().unwrap()),
                e[16] == 1,
            )))
        }
        _ => unreachable!(),
    }
}
fn write_edge(f: &mut File, a: u64, b: u64, exact: bool) -> io::Result<()> {
    f.write_all(&a.to_le_bytes())?;
    f.write_all(&b.to_le_bytes())?;
    f.write_all(&[u8::from(exact)])
}

/// Merges sorted edge runs while keeping at most `fan_in` readers open.
fn merge_edge_runs(
    paths: &[PathBuf],
    temp_dir: &Path,
    temps: &mut TempFiles,
) -> io::Result<PathBuf> {
    let mut readers: Vec<File> = paths.iter().map(File::open).collect::<io::Result<_>>()?;
    let mut heads: Vec<Option<(u64, u64, bool)>> = readers
        .iter_mut()
        .map(read_edge)
        .collect::<io::Result<_>>()?;
    let mut output = temps.create(temp_dir, "merge")?;
    let output_path = temps.0.last().expect("created output path").clone();
    let mut previous: Option<(u64, u64, bool)> = None;
    loop {
        let next = heads
            .iter()
            .enumerate()
            .filter_map(|(i, edge)| edge.map(|e| (i, e)))
            .min_by_key(|(_, e)| (e.0, e.1));
        let Some((run_id, edge)) = next else { break };
        heads[run_id] = read_edge(&mut readers[run_id])?;
        match previous {
            Some((a, b, exact)) if a == edge.0 && b == edge.1 => {
                previous = Some((a, b, exact || edge.2));
            }
            Some((a, b, exact)) => {
                write_edge(&mut output, a, b, exact)?;
                previous = Some(edge);
            }
            None => previous = Some(edge),
        }
    }
    if let Some((a, b, exact)) = previous {
        write_edge(&mut output, a, b, exact)?;
    }
    output.flush()?;
    drop(output);
    drop(readers);
    for path in paths {
        temps.remove(path);
    }
    Ok(output_path)
}

const EDGE_FAN_IN: usize = 16;

fn add_edge_run(
    path: PathBuf,
    level: usize,
    levels: &mut Vec<Vec<PathBuf>>,
    temp_dir: &Path,
    temps: &mut TempFiles,
) -> io::Result<()> {
    if levels.len() <= level {
        levels.resize_with(level + 1, Vec::new);
    }
    levels[level].push(path);
    if levels[level].len() == EDGE_FAN_IN {
        let batch = std::mem::take(&mut levels[level]);
        let merged = merge_edge_runs(&batch, temp_dir, temps)?;
        add_edge_run(merged, level + 1, levels, temp_dir, temps)?;
    }
    Ok(())
}

fn read_record_location(
    meta_file: &mut File,
    offsets_file: &mut File,
    id: u64,
) -> io::Result<(u64, u32)> {
    offsets_file.seek(SeekFrom::Start(id * 8))?;
    let mut b = [0; 8];
    offsets_file.read_exact(&mut b)?;
    meta_file.seek(SeekFrom::Start(u64::from_le_bytes(b)))?;
    meta_file.read_exact(&mut b)?;
    let offset = u64::from_le_bytes(b);
    meta_file.read_exact(&mut b[..4])?;
    Ok((offset, u32::from_le_bytes(b[..4].try_into().unwrap())))
}

fn read_verified_edge(f: &mut File) -> io::Result<Option<(u64, u64, f64, bool)>> {
    let mut e = [0u8; 25];
    match f.read(&mut e[..1])? {
        0 => Ok(None),
        1 => {
            f.read_exact(&mut e[1..])?;
            Ok(Some((
                u64::from_le_bytes(e[..8].try_into().unwrap()),
                u64::from_le_bytes(e[8..16].try_into().unwrap()),
                f64::from_bits(u64::from_le_bytes(e[16..24].try_into().unwrap())),
                e[24] == 1,
            )))
        }
        _ => unreachable!(),
    }
}

/// Ingests bounded JSONL records. Text and candidate edges are spooled to disk; the active exact
/// and LSH indexes are charged against `memory_limit_bytes`. Candidate edges are externally sorted
/// with bounded merge fan-in before similarity verification.
pub fn deduplicate<R: Read>(input: R, o: &Options) -> Result<ResultSet, DedupError> {
    validate(o)?;
    std::fs::create_dir_all(&o.temp_dir)?;
    let mut temps = TempFiles::default();
    let result = (|| {
        let mut text_file = temps.create(&o.temp_dir, "text")?;
        let mut meta_file = temps.create(&o.temp_dir, "meta")?;
        let mut offsets_file = temps.create(&o.temp_dir, "offsets")?;
        let mut edge_file = temps.create(&o.temp_dir, "edges")?;
        let mut stats = Stats::default();
        let mut reader = BufReader::with_capacity(8192, input);
        let mut line = Vec::new();
        let mut line_no = 0u64;
        let floor = working_floor(o);
        let mut index_bytes = 0usize;
        let mut buckets: HashMap<(usize, u64), Vec<u64>> = HashMap::new();
        let mut exact: HashMap<[u8; 32], u64> = HashMap::new();

        loop {
            if index_bytes.saturating_add(floor) > o.memory_limit_bytes {
                return Err(DedupError::Invalid(format!(
                    "exact and LSH indexes exceed configured memory limit {} bytes",
                    o.memory_limit_bytes
                )));
            }
            line.clear();
            let n = bounded_line(&mut reader, &mut line, o.max_record_bytes + 2)?;
            if n == 0 {
                break;
            }
            line_no += 1;
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.len() > o.max_record_bytes {
                return Err(DedupError::Oversized {
                    line: line_no,
                    limit: o.max_record_bytes,
                });
            }
            stats.input_records += 1;
            let raw = extract_text(&line, &o.text_field)?.ok_or_else(|| {
                DedupError::Invalid(format!(
                    "record {line_no} lacks string field {}",
                    o.text_field
                ))
            })?;
            let text = canonical(&raw);
            let shingle_budget = o
                .memory_limit_bytes
                .saturating_sub(index_bytes.saturating_add(floor));
            let (shingle_set, shingle_bytes) = shingles(&text, o, shingle_budget)?;
            let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
            let signature = signature(&shingle_set, o);
            let id = stats.input_records - 1;
            let offset = text_file.seek(SeekFrom::End(0))?;
            if text.len() > u32::MAX as usize {
                return Err(DedupError::Invalid(
                    "canonical record exceeds storage format".into(),
                ));
            }
            text_file.write_all(text.as_bytes())?;

            let duplicate_of = exact.get(&digest).copied();
            if let Some(previous) = duplicate_of {
                write_edge(&mut edge_file, previous, id, true)?;
            } else {
                let cost = 160usize;
                if index_bytes
                    .saturating_add(cost)
                    .saturating_add(floor)
                    .saturating_add(shingle_bytes)
                    > o.memory_limit_bytes
                {
                    return Err(DedupError::Invalid(format!(
                        "exact and LSH indexes exceed configured memory limit {} bytes",
                        o.memory_limit_bytes
                    )));
                }
                exact.insert(digest, id);
                index_bytes = index_bytes.saturating_add(cost);
                stats.unique_records += 1;
            }

            if duplicate_of.is_none() {
                let bucket_width = o.min_hashes / o.bands;
                for (band, values) in signature.chunks(bucket_width).enumerate() {
                    let mut bytes = Vec::with_capacity(values.len() * 8);
                    for value in values {
                        bytes.extend_from_slice(&value.to_le_bytes());
                    }
                    let key = hash64(o.seed.wrapping_add(band as u64), &bytes);
                    let bucket_key = (band, key);
                    if let Some(ids) = buckets.get(&bucket_key) {
                        for previous in ids {
                            write_edge(&mut edge_file, *previous, id, false)?;
                        }
                    }
                    let cost = if buckets.contains_key(&bucket_key) {
                        32
                    } else {
                        192
                    };
                    if index_bytes
                        .saturating_add(cost)
                        .saturating_add(floor)
                        .saturating_add(shingle_bytes)
                        > o.memory_limit_bytes
                    {
                        return Err(DedupError::Invalid(format!(
                            "exact and LSH indexes exceed configured memory limit {} bytes",
                            o.memory_limit_bytes
                        )));
                    }
                    buckets.entry(bucket_key).or_default().push(id);
                    index_bytes = index_bytes.saturating_add(cost);
                }
            }

            let metadata_offset = write_meta(
                &mut meta_file,
                &Meta {
                    offset,
                    length: text.len() as u32,
                    shingles: shingle_set,
                    shingle_bytes: shingle_bytes as u64,
                },
            )?;
            offsets_file.write_all(&metadata_offset.to_le_bytes())?;
            stats.peak_buffered_bytes = stats.peak_buffered_bytes.max(
                index_bytes
                    .saturating_add(floor)
                    .saturating_add(shingle_bytes),
            );
        }

        drop(reader);
        drop(line);
        edge_file.flush()?;
        meta_file.flush()?;
        offsets_file.flush()?;
        text_file.flush()?;
        stats.duplicate_records = stats.input_records - stats.unique_records;
        drop(exact);
        drop(buckets);

        // Sort candidate edges in bounded chunks and compact runs incrementally. No phase opens
        // more than EDGE_FAN_IN run files, even when a large corpus produces many candidates.
        let run_capacity = (o.memory_limit_bytes / 256).clamp(1, 1_000_000);
        let run_buffer_bytes = run_capacity.saturating_mul(std::mem::size_of::<(u64, u64, bool)>());
        if run_buffer_bytes > o.memory_limit_bytes {
            return Err(DedupError::Invalid(
                "candidate sort buffer exceeds configured memory limit".into(),
            ));
        }
        stats.peak_buffered_bytes = stats.peak_buffered_bytes.max(run_buffer_bytes);
        let mut levels: Vec<Vec<PathBuf>> = Vec::new();
        edge_file.seek(SeekFrom::Start(0))?;
        loop {
            let mut chunk = Vec::with_capacity(run_capacity);
            while chunk.len() < run_capacity {
                let Some(edge) = read_edge(&mut edge_file)? else {
                    break;
                };
                chunk.push(edge);
            }
            if chunk.is_empty() {
                break;
            }
            chunk.sort_unstable_by_key(|edge| (edge.0, edge.1));
            let mut run = temps.create(&o.temp_dir, "run")?;
            let run_path = temps.0.last().expect("created run path").clone();
            for (a, b, is_exact) in chunk {
                write_edge(&mut run, a, b, is_exact)?;
            }
            run.flush()?;
            drop(run);
            let pending_runs = levels.iter().map(Vec::len).sum::<usize>().saturating_add(1);
            let merge_bytes = pending_runs
                .saturating_mul(std::mem::size_of::<PathBuf>().saturating_mul(2))
                .saturating_add(EDGE_FAN_IN.saturating_mul(128))
                .saturating_add(1024);
            let sort_work = run_buffer_bytes.saturating_add(merge_bytes);
            if sort_work > o.memory_limit_bytes {
                return Err(DedupError::Invalid(format!(
                    "candidate run metadata exceeds configured memory limit {} bytes",
                    o.memory_limit_bytes
                )));
            }
            stats.peak_buffered_bytes = stats.peak_buffered_bytes.max(sort_work);
            add_edge_run(run_path, 0, &mut levels, &o.temp_dir, &mut temps)?;
        }
        let mut runs: Vec<PathBuf> = levels.into_iter().flatten().collect();
        while runs.len() > 1 {
            let mut next = Vec::new();
            for batch in runs.chunks(EDGE_FAN_IN) {
                if batch.len() == 1 {
                    next.push(batch[0].clone());
                } else {
                    next.push(merge_edge_runs(batch, &o.temp_dir, &mut temps)?);
                }
            }
            runs = next;
        }

        let record_count = usize::try_from(stats.input_records)
            .map_err(|_| DedupError::Invalid("record count exceeds addressable memory".into()))?;
        let parent_bytes = record_count.saturating_mul(std::mem::size_of::<u64>());
        if (record_count as u64).saturating_mul(96) > o.memory_limit_bytes as u64 {
            return Err(DedupError::Invalid(format!(
                "clustering structures exceed configured memory limit {} bytes",
                o.memory_limit_bytes
            )));
        }
        let mut parent: Vec<u64> = (0..stats.input_records).collect();
        let mut verified_file = temps.create(&o.temp_dir, "verified")?;
        if let Some(run_path) = runs.first() {
            let mut candidates = File::open(run_path)?;
            while let Some((a, b, is_exact)) = read_edge(&mut candidates)? {
                stats.candidate_pairs = stats.candidate_pairs.saturating_add(1);
                let shingle_bytes =
                    read_meta_shingle_bytes(&mut meta_file, &mut offsets_file, a)?.saturating_add(
                        read_meta_shingle_bytes(&mut meta_file, &mut offsets_file, b)?,
                    );
                if (parent_bytes as u64)
                    .saturating_add(shingle_bytes)
                    .saturating_add(4096)
                    > o.memory_limit_bytes as u64
                {
                    return Err(DedupError::Invalid(format!(
                        "candidate verification exceeds configured memory limit {} bytes",
                        o.memory_limit_bytes
                    )));
                }
                stats.peak_buffered_bytes = stats.peak_buffered_bytes.max(
                    parent_bytes
                        .saturating_add(shingle_bytes as usize)
                        .saturating_add(4096),
                );
                let left = read_meta(&mut meta_file, &mut offsets_file, a)?;
                let right = read_meta(&mut meta_file, &mut offsets_file, b)?;
                let score = similarity(&left.shingles, &right.shingles);
                if score >= o.min_similarity || is_exact {
                    let left_root = root(&mut parent, a);
                    let right_root = root(&mut parent, b);
                    if left_root != right_root {
                        let low = left_root.min(right_root);
                        let high = left_root.max(right_root);
                        parent[high as usize] = low;
                    }
                    verified_file.write_all(&a.to_le_bytes())?;
                    verified_file.write_all(&b.to_le_bytes())?;
                    verified_file.write_all(&score.to_bits().to_le_bytes())?;
                    verified_file.write_all(&[u8::from(is_exact)])?;
                }
            }
        }
        verified_file.flush()?;

        // Grouping and the final result are materialized only after ingestion indexes are dropped.
        // A conservative per-record allowance covers union-find plus the temporary grouping map.
        let mut groups: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for id in 0..stats.input_records {
            let representative = root(&mut parent, id);
            groups.entry(representative).or_default().push(id);
        }
        drop(parent);
        let cluster_count = groups.values().filter(|members| members.len() > 1).count();
        let clustered_members = groups
            .values()
            .filter(|members| members.len() > 1)
            .map(|members| members.len() as u64)
            .sum::<u64>();
        let evidence_count = verified_file.metadata()?.len() / 25;
        let mut output_bytes = (record_count as u64)
            .saturating_mul(8)
            .saturating_add(clustered_members.saturating_mul(8))
            .saturating_add((cluster_count as u64).saturating_mul(128))
            .saturating_add(evidence_count.saturating_mul(64));
        let grouping_bytes = (record_count as u64)
            .saturating_mul(96)
            .saturating_add((cluster_count as u64).saturating_mul(64))
            .saturating_add(evidence_count.saturating_mul(64));
        if grouping_bytes > o.memory_limit_bytes as u64 {
            return Err(DedupError::Invalid(format!(
                "cluster output exceeds configured memory limit {} bytes",
                o.memory_limit_bytes
            )));
        }
        let representative_text_bytes = groups
            .iter()
            .filter(|(_, members)| members.len() > 1)
            .try_fold(0u64, |total, (representative, _)| {
                read_record_location(&mut meta_file, &mut offsets_file, *representative)
                    .map(|(_, length)| total.saturating_add(length as u64))
            })?;
        let construction_bytes = grouping_bytes.saturating_add(representative_text_bytes);
        if construction_bytes > o.memory_limit_bytes as u64 {
            return Err(DedupError::Invalid(format!(
                "materialized clusters exceed configured memory limit {} bytes",
                o.memory_limit_bytes
            )));
        }
        stats.peak_buffered_bytes = stats.peak_buffered_bytes.max(construction_bytes as usize);
        let mut record_representatives = vec![u64::MAX; record_count];
        let mut clusters = Vec::with_capacity(cluster_count);
        for (representative, members) in groups {
            if members.len() < 2 {
                continue;
            }
            let (offset, length) =
                read_record_location(&mut meta_file, &mut offsets_file, representative)?;
            output_bytes = output_bytes.saturating_add(length as u64);
            if output_bytes > o.memory_limit_bytes as u64 {
                return Err(DedupError::Invalid(format!(
                    "materialized clusters exceed configured memory limit {} bytes",
                    o.memory_limit_bytes
                )));
            }
            text_file.seek(SeekFrom::Start(offset))?;
            let mut text = vec![0; length as usize];
            text_file.read_exact(&mut text)?;
            for member in &members {
                record_representatives[*member as usize] = representative;
            }
            let representative_text = String::from_utf8(text).map_err(|_| {
                DedupError::Invalid("canonical record contains invalid UTF-8".into())
            })?;
            clusters.push(Cluster {
                representative_id: representative,
                representative_text,
                members,
                evidence: Vec::new(),
            });
        }
        verified_file.seek(SeekFrom::Start(0))?;
        while let Some((left, right, score, is_exact)) = read_verified_edge(&mut verified_file)? {
            let representative = record_representatives[left as usize];
            let cluster_index = clusters
                .binary_search_by_key(&representative, |cluster| cluster.representative_id)
                .map_err(|_| {
                    DedupError::Invalid("verified edge is missing its output cluster".into())
                })?;
            clusters[cluster_index].evidence.push(MatchEvidence {
                left_record_id: left,
                right_record_id: right,
                similarity: score,
                exact: is_exact,
            });
        }
        stats.peak_buffered_bytes = stats.peak_buffered_bytes.max(output_bytes as usize);
        if stats.peak_buffered_bytes > o.memory_limit_bytes {
            return Err(DedupError::Invalid(format!(
                "materialized result exceeds configured memory limit {} bytes",
                o.memory_limit_bytes
            )));
        }
        Ok(ResultSet { stats, clusters })
    })();
    drop(temps);
    result
}

fn root(parent: &mut [u64], i: u64) -> u64 {
    let mut representative = i;
    while parent[representative as usize] != representative {
        representative = parent[representative as usize];
    }
    let mut current = i;
    while parent[current as usize] != current {
        let next = parent[current as usize];
        parent[current as usize] = representative;
        current = next;
    }
    representative
}
