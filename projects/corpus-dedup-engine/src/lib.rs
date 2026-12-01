use serde_json::Value;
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
    pub record_id: u64,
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

fn validate(o: &Options) -> Result<(), DedupError> {
    if o.shingle_size == 0 {
        return Err(DedupError::Invalid("shingle size must be positive".into()));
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
    if o.max_record_bytes == 0 || o.max_record_bytes == usize::MAX || o.memory_limit_bytes < 256 {
        return Err(DedupError::Invalid(
            "record and memory limits are too small".into(),
        ));
    }
    Ok(())
}
fn canonical(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn shingles(text: &str, o: &Options) -> BTreeSet<String> {
    match o.shingle_mode {
        ShingleMode::Tokens => {
            let v: Vec<_> = text.split_whitespace().collect();
            if v.len() < o.shingle_size {
                return if v.is_empty() {
                    BTreeSet::new()
                } else {
                    [v.join(" ")].into_iter().collect()
                };
            }
            v.windows(o.shingle_size).map(|w| w.join(" ")).collect()
        }
        ShingleMode::Characters => {
            let v: Vec<_> = text.chars().collect();
            if v.len() < o.shingle_size {
                return if v.is_empty() {
                    BTreeSet::new()
                } else {
                    [text.into()].into_iter().collect()
                };
            }
            v.windows(o.shingle_size)
                .map(|w| w.iter().collect())
                .collect()
        }
    }
}
fn hash_shingle(seed: u64, s: &str) -> u64 {
    let mut h = Sha256::new();
    h.update(seed.to_le_bytes());
    h.update(s.as_bytes());
    u64::from_le_bytes(h.finalize()[..8].try_into().expect("digest prefix"))
}
fn signature(sh: &BTreeSet<String>, o: &Options) -> Vec<u64> {
    (0..o.min_hashes)
        .map(|i| {
            sh.iter()
                .map(|x| hash_shingle(o.seed.wrapping_add(i as u64), x))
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
fn field<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    let mut cur = v;
    for p in path.split('.') {
        cur = cur.get(p)?;
    }
    cur.as_str()
}
fn read_text(file: &mut File, offset: u64, len: u32) -> io::Result<String> {
    file.seek(SeekFrom::Start(offset))?;
    let mut b = vec![0; len as usize];
    file.read_exact(&mut b)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}
fn push_text(file: &mut File, text: &str) -> io::Result<(u64, u32)> {
    let off = file.seek(SeekFrom::End(0))?;
    let bytes = text.as_bytes();
    file.write_all(bytes)?;
    Ok((off, bytes.len() as u32))
}

/// Processes JSONL one bounded record at a time. Corpus text and signatures are stored in
/// temporary files; only the configured working index and pair evidence occupy memory.
pub fn deduplicate<R: Read>(input: R, options: &Options) -> Result<ResultSet, DedupError> {
    validate(options)?;
    std::fs::create_dir_all(&options.temp_dir)?;
    let text_path = temp_path(&options.temp_dir, "corpus-text");
    let mut text_file = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&text_path)?;
    let mut reader = BufReader::new(input);
    let mut stats = Stats::default();
    let mut line = Vec::new();
    let mut line_no = 0u64;
    let mut buckets: HashMap<(usize, u64), Vec<u64>> = HashMap::new();
    let mut exact: HashMap<[u8; 32], Vec<u64>> = HashMap::new();
    let mut records: Vec<Meta> = Vec::new();
    let mut candidates: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut exact_ids: HashMap<u64, u64> = HashMap::new();
    let mut estimated = 0usize;
    loop {
        line.clear();
        let n = read_bounded_line(&mut reader, &mut line, options.max_record_bytes + 1)?;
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
        if line.len() > options.max_record_bytes {
            return Err(DedupError::Oversized {
                line: line_no,
                limit: options.max_record_bytes,
            });
        }
        stats.input_records += 1;
        let value: Value = serde_json::from_slice(&line)?;
        let raw = field(&value, &options.text_field).ok_or_else(|| {
            DedupError::Invalid(format!(
                "record {line_no} lacks string field {}",
                options.text_field
            ))
        })?;
        let text = canonical(raw);
        let sh = shingles(&text, options);
        let sig = signature(&sh, options);
        let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        let id = stats.input_records - 1;
        let (offset, length) = push_text(&mut text_file, &text)?;
        let exact_match = exact.get(&digest).and_then(|ids| ids.first()).copied();
        if let Some(prev) = exact_match {
            exact_ids.insert(id, prev);
            candidates.insert((prev, id));
        } else {
            stats.unique_records += 1;
            exact.entry(digest).or_default().push(id);
        }
        for (band, chunk) in sig.chunks(options.min_hashes / options.bands).enumerate() {
            let mut bytes = Vec::with_capacity(chunk.len() * 8);
            for x in chunk {
                bytes.extend_from_slice(&x.to_le_bytes())
            }
            let key = hash_shingle(
                options.seed.wrapping_add(band as u64),
                std::str::from_utf8(
                    &bytes
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                        .into_bytes(),
                )
                .unwrap_or(""),
            );
            let k = (band, key);
            if let Some(ids) = buckets.get(&k) {
                for old in ids {
                    candidates.insert((*old, id));
                }
            }
            buckets.entry(k).or_default().push(id);
        }
        let shingle_bytes: usize = sh.iter().map(String::len).sum();
        let cost = std::mem::size_of::<Meta>()
            + sig.len() * 8
            + options.bands * 64
            + shingle_bytes
            + text.len()
            + 256;
        let candidate_cost = candidates.len().saturating_mul(64);
        if estimated
            .saturating_add(cost)
            .saturating_add(candidate_cost)
            > options.memory_limit_bytes
        {
            return Err(DedupError::Invalid(format!("working index exceeds memory limit {} bytes; use fewer hashes/bands or increase limit",options.memory_limit_bytes)));
        }
        estimated += cost;
        stats.peak_buffered_bytes = stats
            .peak_buffered_bytes
            .max(estimated + candidates.len() * 64 + line.capacity());
        records.push(Meta {
            offset,
            length,
            shingles: sh,
        });
    }
    stats.duplicate_records = stats.input_records - stats.unique_records;
    stats.candidate_pairs = candidates.len() as u64;
    let mut parent: Vec<usize> = (0..records.len()).collect();
    let mut evidence: Vec<Vec<MatchEvidence>> = vec![Vec::new(); records.len()];
    for (a, b) in candidates {
        let (i, j) = (a as usize, b as usize);
        let score = similarity(&records[i].shingles, &records[j].shingles);
        let is_exact = exact_ids.get(&b) == Some(&a)
            || score == 1.0 && records[i].shingles == records[j].shingles;
        if score >= options.min_similarity || is_exact {
            let ri = root(&mut parent, i);
            let rj = root(&mut parent, j);
            if ri != rj {
                parent[rj] = ri;
            }
            evidence[i].push(MatchEvidence {
                record_id: b,
                similarity: score,
                exact: is_exact,
            });
            evidence[j].push(MatchEvidence {
                record_id: a,
                similarity: score,
                exact: is_exact,
            });
        }
    }
    let mut groups: BTreeMap<usize, Vec<u64>> = BTreeMap::new();
    for id in 0..records.len() {
        let r = root(&mut parent, id);
        groups.entry(r).or_default().push(id as u64)
    }
    let mut clusters = Vec::new();
    for (_, members) in groups {
        if members.len() < 2 {
            continue;
        }
        let representative_id = members[0];
        let mut ev = Vec::new();
        for m in members.iter().skip(1) {
            let x = &evidence[*m as usize];
            if let Some(item) = x.iter().find(|e| e.record_id == representative_id) {
                ev.push(item.clone())
            } else {
                ev.push(MatchEvidence {
                    record_id: *m,
                    similarity: 0.0,
                    exact: false,
                })
            }
        }
        let representative_text = read_text(
            &mut text_file,
            records[representative_id as usize].offset,
            records[representative_id as usize].length,
        )?;
        clusters.push(Cluster {
            representative_id,
            representative_text,
            members,
            evidence: ev,
        });
    }
    drop(text_file);
    std::fs::remove_file(text_path)?;
    Ok(ResultSet { stats, clusters })
}
#[derive(Clone)]
struct Meta {
    offset: u64,
    length: u32,
    shingles: BTreeSet<String>,
}
fn root(parent: &mut [usize], i: usize) -> usize {
    if parent[i] != i {
        let r = root(parent, parent[i]);
        parent[i] = r;
    }
    parent[i]
}
fn temp_path(dir: &Path, prefix: &str) -> PathBuf {
    dir.join(format!(
        "{prefix}-{}-{}.tmp",
        std::process::id(),
        TEMP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
}
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    limit: usize,
) -> io::Result<usize> {
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(line.len());
        }
        let take = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or(available.len(), |i| i + 1);
        let room = limit.saturating_sub(line.len());
        let copy = take.min(room);
        line.extend_from_slice(&available[..copy]);
        reader.consume(take);
        if copy < take || line.len() >= limit || line.last() == Some(&b'\n') {
            return Ok(line.len());
        }
    }
}
static TEMP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
