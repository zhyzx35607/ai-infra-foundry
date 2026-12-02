//! Bounded-memory JSONL deduplication using deterministic shingling, MinHash and LSH.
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

#[derive(Clone)]
struct Meta {
    offset: u64,
    length: u32,
    shingles: BTreeSet<String>,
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
    if o.max_record_bytes == 0 || o.memory_limit_bytes < 1024 {
        return Err(DedupError::Invalid(
            "record and memory limits are too small (minimum memory limit is 1024 bytes)".into(),
        ));
    }
    // The in-memory index is explicitly bounded. A single record plus its transient shingle/signature
    // work must fit; otherwise fail before accepting input rather than silently exceed the limit.
    let working_floor = o
        .max_record_bytes
        .min(4096)
        .saturating_add(o.min_hashes.saturating_mul(8))
        .saturating_add(512);
    if working_floor > o.memory_limit_bytes {
        return Err(DedupError::Invalid(
            "memory limit cannot accommodate configured record and signature buffers".into(),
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
                    [text.to_owned()].into_iter().collect()
                };
            }
            v.windows(o.shingle_size)
                .map(|w| w.iter().collect())
                .collect()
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
fn field<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    let mut cur = v;
    for p in path.split('.') {
        cur = cur.get(p)?;
    }
    cur.as_str()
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
    f.read_exact(&mut b[..4])?;
    let n = u32::from_le_bytes(b[..4].try_into().unwrap());
    let mut sh = BTreeSet::new();
    for _ in 0..n {
        f.read_exact(&mut b[..4])?;
        let len = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
        let mut s = vec![0; len];
        f.read_exact(&mut s)?;
        sh.insert(String::from_utf8_lossy(&s).into_owned());
    }
    Ok(Meta {
        offset,
        length,
        shingles: sh,
    })
}
fn read_edge(f: &mut File) -> io::Result<Option<(u64, u64, bool)>> {
    let mut e = [0u8; 17];
    match f.read_exact(&mut e) {
        Ok(()) => Ok(Some((
            u64::from_le_bytes(e[..8].try_into().unwrap()),
            u64::from_le_bytes(e[8..16].try_into().unwrap()),
            e[16] == 1,
        ))),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(err) => Err(err),
    }
}

/// Ingests bounded JSONL records. Text is spooled to disk; exact and LSH indexes are bounded by
/// `memory_limit_bytes`, and candidate edges spill to disk. Results are ordered by input ID.
pub fn deduplicate<R: Read>(input: R, o: &Options) -> Result<ResultSet, DedupError> {
    validate(o)?;
    std::fs::create_dir_all(&o.temp_dir)?;
    let (text_path, mut text_file) = create_temp(&o.temp_dir, "text")?;
    let (meta_path, mut meta_file) = create_temp(&o.temp_dir, "meta")?;
    let (offsets_path, mut offsets_file) = create_temp(&o.temp_dir, "offsets")?;
    let (edge_path, mut edge_file) = create_temp(&o.temp_dir, "edges")?;
    let mut paths = vec![
        text_path.clone(),
        meta_path.clone(),
        offsets_path.clone(),
        edge_path.clone(),
    ];
    let result = (|| {
        let mut reader = BufReader::new(input);
        let mut stats = Stats::default();
        let mut line = Vec::new();
        let mut line_no = 0u64;
        // Buckets retain only bounded recent IDs. Disk edge records preserve candidate evidence.
        let mut buckets: HashMap<(usize, u64), Vec<u64>> = HashMap::new();
        let mut exact: HashMap<[u8; 32], u64> = HashMap::new();
        let mut estimate = 0usize;
        loop {
            line.clear();
            let n = bounded_line(&mut reader, &mut line, o.max_record_bytes + 1)?;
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
            estimate = estimate.saturating_sub(line.capacity().min(o.max_record_bytes));
            stats.input_records += 1;
            let v: Value = serde_json::from_slice(&line)?;
            let raw = field(&v, &o.text_field).ok_or_else(|| {
                DedupError::Invalid(format!(
                    "record {line_no} lacks string field {}",
                    o.text_field
                ))
            })?;
            let text = canonical(raw);
            let sh = shingles(&text, o);
            let sig = signature(&sh, o);
            let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
            let id = stats.input_records - 1;
            let shingle_mem = sh.iter().map(|s| s.len().saturating_add(32)).sum::<usize>();
            let record_work = line
                .len()
                .saturating_mul(3)
                .saturating_add(shingle_mem)
                .saturating_add(sig.len() * 8)
                .saturating_add(512);
            if estimate.saturating_add(record_work) > o.memory_limit_bytes {
                return Err(DedupError::Invalid(format!(
                    "record working set exceeds configured memory limit {} bytes",
                    o.memory_limit_bytes
                )));
            }
            let offset = text_file.seek(SeekFrom::End(0))?;
            let bytes = text.as_bytes();
            if bytes.len() > u32::MAX as usize {
                return Err(DedupError::Invalid(
                    "canonical record exceeds storage format".into(),
                ));
            }
            text_file.write_all(bytes)?;
            let dup = exact.get(&digest).copied();
            if let Some(prev) = dup {
                edge_file.write_all(&prev.to_le_bytes())?;
                edge_file.write_all(&id.to_le_bytes())?;
                edge_file.write_all(&1u8.to_le_bytes())?;
            } else {
                stats.unique_records += 1;
                exact.insert(digest, id);
            }
            let bucket_width = o.min_hashes / o.bands;
            for (band, chunk) in sig.chunks(bucket_width).enumerate() {
                let mut bytes = Vec::with_capacity(chunk.len() * 8);
                for x in chunk {
                    bytes.extend_from_slice(&x.to_le_bytes());
                }
                let key = hash64(o.seed.wrapping_add(band as u64), &bytes);
                let k = (band, key);
                if let Some(ids) = buckets.get(&k) {
                    for old in ids {
                        if dup != Some(*old) {
                            edge_file.write_all(&old.to_le_bytes())?;
                            edge_file.write_all(&id.to_le_bytes())?;
                            edge_file.write_all(&0u8.to_le_bytes())?;
                        }
                    }
                }
                let add = std::mem::size_of::<(usize, u64)>() + std::mem::size_of::<u64>();
                let bucket = buckets.entry(k).or_default();
                if estimate.saturating_add(add) < o.memory_limit_bytes / 2 {
                    bucket.push(id);
                    estimate += add;
                } else {
                    return Err(DedupError::Invalid(format!(
                        "exact and LSH indexes exceed configured memory limit {} bytes",
                        o.memory_limit_bytes
                    )));
                }
            }
            let meta_pos = write_meta(
                &mut meta_file,
                &Meta {
                    offset,
                    length: bytes.len() as u32,
                    shingles: sh.clone(),
                },
            )?;
            offsets_file.write_all(&meta_pos.to_le_bytes())?;
            estimate = estimate.saturating_add(record_work);
            stats.peak_buffered_bytes = stats
                .peak_buffered_bytes
                .max(estimate.min(o.memory_limit_bytes));
            if estimate > o.memory_limit_bytes {
                return Err(DedupError::Invalid(format!(
                    "working index exceeds configured memory limit {} bytes",
                    o.memory_limit_bytes
                )));
            }
        }
        edge_file.flush()?;
        meta_file.flush()?;
        offsets_file.flush()?;
        text_file.flush()?;
        stats.duplicate_records = stats.input_records - stats.unique_records;
        let mut parent: Vec<u64> = (0..stats.input_records).collect();
        let mut links: BTreeMap<u64, Vec<MatchEvidence>> = BTreeMap::new();
        let base_cluster_bytes = stats.input_records.saturating_mul(8);
        if base_cluster_bytes > o.memory_limit_bytes as u64 {
            return Err(DedupError::Invalid(format!(
                "cluster index exceeds configured memory limit {} bytes",
                o.memory_limit_bytes
            )));
        }
        // Keep candidate sorting bounded by the configured memory limit.
        let run_capacity = (o.memory_limit_bytes / 64).max(1);
        let mut runs = Vec::new();
        edge_file.seek(SeekFrom::Start(0))?;
        loop {
            let mut chunk = Vec::with_capacity(run_capacity);
            for _ in 0..run_capacity {
                let mut e = [0u8; 17];
                match edge_file.read_exact(&mut e) {
                    Ok(()) => chunk.push((
                        u64::from_le_bytes(e[..8].try_into().unwrap()),
                        u64::from_le_bytes(e[8..16].try_into().unwrap()),
                        e[16] == 1,
                    )),
                    Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => break,
                    Err(err) => return Err(err.into()),
                }
            }
            if chunk.is_empty() {
                break;
            }
            chunk.sort_unstable_by_key(|x| (x.0, x.1));
            let (path, mut run) = create_temp(&o.temp_dir, "run")?;
            paths.push(path);
            for (a, b, exact) in chunk {
                run.write_all(&a.to_le_bytes())?;
                run.write_all(&b.to_le_bytes())?;
                run.write_all(&[u8::from(exact)])?;
            }
            run.flush()?;
            runs.push(run);
        }
        let mut heads = Vec::with_capacity(runs.len());
        for run in &mut runs {
            run.seek(SeekFrom::Start(0))?;
            heads.push(read_edge(run)?);
        }
        let mut previous = None;
        loop {
            let next = heads
                .iter()
                .enumerate()
                .filter_map(|(i, edge)| edge.map(|e| (i, e)))
                .min_by_key(|(_, e)| (e.0, e.1));
            let Some((run_id, (a, b, is_exact))) = next else {
                break;
            };
            heads[run_id] = read_edge(&mut runs[run_id])?;
            if previous == Some((a, b)) {
                continue;
            }
            previous = Some((a, b));
            stats.candidate_pairs += 1;
            if stats
                .candidate_pairs
                .saturating_mul(48)
                .saturating_add(stats.input_records.saturating_mul(8))
                > o.memory_limit_bytes as u64
            {
                return Err(DedupError::Invalid(format!(
                    "candidate verification and clustering exceed configured memory limit {} bytes",
                    o.memory_limit_bytes
                )));
            }
            let ma = read_meta(&mut meta_file, &mut offsets_file, a)?;
            let mb = read_meta(&mut meta_file, &mut offsets_file, b)?;
            let score = similarity(&ma.shingles, &mb.shingles);
            let exact = is_exact;
            if score >= o.min_similarity || exact {
                let next_evidence_bytes = links
                    .values()
                    .map(|v| v.len() as u64)
                    .sum::<u64>()
                    .saturating_add(2)
                    .saturating_mul(40);
                if base_cluster_bytes.saturating_add(next_evidence_bytes)
                    > o.memory_limit_bytes as u64
                {
                    return Err(DedupError::Invalid(format!(
                        "verified match evidence exceeds configured memory limit {} bytes",
                        o.memory_limit_bytes
                    )));
                }
                let ra = root(&mut parent, a);
                let rb = root(&mut parent, b);
                if ra != rb {
                    parent[rb as usize] = ra.min(rb);
                }
                links.entry(a).or_default().push(MatchEvidence {
                    record_id: b,
                    similarity: score,
                    exact,
                });
                links.entry(b).or_default().push(MatchEvidence {
                    record_id: a,
                    similarity: score,
                    exact,
                });
            }
        }
        let mut groups: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        let mut group_bytes = base_cluster_bytes;
        for id in 0..stats.input_records {
            let r = root(&mut parent, id);
            groups.entry(r).or_default().push(id);
            group_bytes = group_bytes.saturating_add(16);
            if group_bytes > o.memory_limit_bytes as u64 {
                return Err(DedupError::Invalid(format!(
                    "cluster output exceeds configured memory limit {} bytes",
                    o.memory_limit_bytes
                )));
            }
        }
        let mut clusters = Vec::new();
        let mut output_bytes = group_bytes;
        for (_, members) in groups {
            if members.len() < 2 {
                continue;
            }
            let rep = members[0];
            let mut evidence = Vec::new();
            for member in members.iter().skip(1) {
                let found = links
                    .get(&rep)
                    .and_then(|v| v.iter().find(|x| x.record_id == *member));
                if let Some(item) = found {
                    evidence.push(item.clone());
                } else {
                    evidence.push(MatchEvidence {
                        record_id: *member,
                        similarity: 0.0,
                        exact: false,
                    });
                }
            }
            let m = read_meta(&mut meta_file, &mut offsets_file, rep)?;
            text_file.seek(SeekFrom::Start(m.offset))?;
            let mut t = vec![0; m.length as usize];
            text_file.read_exact(&mut t)?;
            output_bytes = output_bytes
                .saturating_add((members.len() as u64).saturating_mul(16))
                .saturating_add(t.len() as u64);
            if output_bytes > o.memory_limit_bytes as u64 {
                return Err(DedupError::Invalid(format!(
                    "materialized clusters exceed configured memory limit {} bytes",
                    o.memory_limit_bytes
                )));
            }
            clusters.push(Cluster {
                representative_id: rep,
                representative_text: String::from_utf8_lossy(&t).into_owned(),
                members,
                evidence,
            });
        }
        Ok(ResultSet { stats, clusters })
    })();
    drop(text_file);
    drop(meta_file);
    drop(offsets_file);
    drop(edge_file);
    for p in paths.drain(..) {
        let _ = std::fs::remove_file(p);
    }
    result
}
fn root(parent: &mut [u64], i: u64) -> u64 {
    if parent[i as usize] != i {
        let r = root(parent, parent[i as usize]);
        parent[i as usize] = r;
    }
    parent[i as usize]
}
