use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    fs::{self, File},
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tokenizer {
    pub lowercase: bool,
    pub min_chars: usize,
    pub max_chars: usize,
}
impl Default for Tokenizer {
    fn default() -> Self {
        Self {
            lowercase: true,
            min_chars: 1,
            max_chars: 128,
        }
    }
}
impl Tokenizer {
    pub fn tokenize(&self, text: &str) -> Vec<String> {
        let normalized = if self.lowercase {
            text.to_lowercase()
        } else {
            text.to_owned()
        };
        normalized
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| {
                let n = s.chars().count();
                n >= self.min_chars && n <= self.max_chars
            })
            .map(str::to_owned)
            .collect()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Posting {
    pub doc_id: u64,
    pub tf: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Segment {
    pub terms: BTreeMap<String, Vec<Posting>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub tokenizer: Tokenizer,
    pub documents: Vec<String>,
    pub lengths: Vec<u64>,
    pub segments: Vec<String>,
    pub term_ids: BTreeMap<String, u64>,
}
#[derive(Clone, Debug)]
pub struct BuildOptions {
    pub tokenizer: Tokenizer,
    pub segment_docs: usize,
}
impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            tokenizer: Tokenizer::default(),
            segment_docs: 1000,
        }
    }
}
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    Invalid(String),
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json(e) => write!(f, "{e}"),
            Self::Invalid(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}

fn atomic_json<T: Serialize>(path: &Path, value: &T) -> Result<(), Error> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = BufWriter::new(File::create(&tmp)?);
        serde_json::to_writer(&mut f, value)?;
        f.flush()?;
        f.get_ref().sync_all()?;
    }
    fs::rename(tmp, path)?;
    Ok(())
}

pub fn build_jsonl(
    input: impl AsRef<Path>,
    dir: impl AsRef<Path>,
    options: &BuildOptions,
) -> Result<Manifest, Error> {
    if options.segment_docs == 0 {
        return Err(Error::Invalid(
            "segment-docs must be greater than zero".into(),
        ));
    }
    let dir = dir.as_ref();
    fs::create_dir_all(dir)?;
    let stage = dir.join(format!(".build-{}", std::process::id()));
    if stage.exists() {
        fs::remove_dir_all(&stage)?;
    }
    fs::create_dir(&stage)?;
    let reader = BufReader::new(File::open(input)?);
    let mut ids = Vec::<String>::new();
    let mut lengths = Vec::<u64>::new();
    let mut seen = BTreeSet::new();
    let mut terms = BTreeMap::<String, u64>::new();
    let mut segs = Vec::new();
    let mut batch = Segment {
        terms: BTreeMap::new(),
    };
    let mut batch_docs = 0usize;
    for (line_no, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let doc: Document = serde_json::from_str(&line)
            .map_err(|e| Error::Invalid(format!("line {}: {e}", line_no + 1)))?;
        if !seen.insert(doc.id.clone()) {
            return Err(Error::Invalid(format!("duplicate document id: {}", doc.id)));
        }
        let doc_id = ids.len() as u64;
        ids.push(doc.id);
        let toks = options.tokenizer.tokenize(&doc.text);
        lengths.push(toks.len() as u64);
        let mut tf = BTreeMap::<String, u32>::new();
        for token in toks {
            *tf.entry(token).or_default() += 1;
        }
        for (term, count) in tf {
            terms.entry(term.clone()).or_insert(0);
            batch
                .terms
                .entry(term)
                .or_default()
                .push(Posting { doc_id, tf: count });
        }
        batch_docs += 1;
        if batch_docs >= options.segment_docs {
            publish_segment(&stage, &mut segs, &mut batch)?;
            batch_docs = 0;
        }
    }
    if !batch.terms.is_empty() {
        publish_segment(&stage, &mut segs, &mut batch)?;
    }
    // DF is the number of unique documents in the union of segment postings.
    for name in &segs {
        let s: Segment = serde_json::from_reader(File::open(stage.join(name))?)?;
        for (term, ps) in s.terms {
            *terms.get_mut(&term).expect("term gathered during indexing") += ps.len() as u64;
        }
    }
    let term_ids = terms
        .keys()
        .enumerate()
        .map(|(i, t)| (t.clone(), i as u64))
        .collect();
    let manifest = Manifest {
        version: 1,
        tokenizer: options.tokenizer.clone(),
        documents: ids,
        lengths,
        segments: segs.clone(),
        term_ids,
    };
    // Segment files are immutable and replaced before the manifest, which is the commit point.
    for name in &segs {
        fs::rename(stage.join(name), dir.join(name))?;
    }
    atomic_json(&dir.join("manifest.json"), &manifest)?;
    fs::remove_dir_all(stage)?;
    Ok(manifest)
}
fn publish_segment(
    dir: &Path,
    segments: &mut Vec<String>,
    segment: &mut Segment,
) -> Result<(), Error> {
    let name = format!("segment-{:06}.json", segments.len());
    atomic_json(&dir.join(&name), segment)?;
    segments.push(name);
    segment.terms.clear();
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
pub struct Attribution {
    pub term: String,
    pub score: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub id: String,
    pub score: f64,
    pub attribution: Vec<Attribution>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Stats {
    pub documents: usize,
    pub terms: usize,
    pub segments: usize,
    pub postings: u64,
}
pub struct Index {
    dir: PathBuf,
    manifest: Manifest,
}
impl Index {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, Error> {
        let dir = dir.as_ref().to_path_buf();
        let manifest: Manifest = serde_json::from_reader(File::open(dir.join("manifest.json"))?)?;
        if manifest.version != 1 || manifest.documents.len() != manifest.lengths.len() {
            return Err(Error::Invalid("unsupported or malformed manifest".into()));
        }
        Ok(Self { dir, manifest })
    }
    pub fn stats(&self) -> Result<Stats, Error> {
        let mut n = 0;
        for s in &self.manifest.segments {
            let seg: Segment = serde_json::from_reader(File::open(self.dir.join(s))?)?;
            n += seg.terms.values().map(|p| p.len() as u64).sum::<u64>();
        }
        Ok(Stats {
            documents: self.manifest.documents.len(),
            terms: self.manifest.term_ids.len(),
            segments: self.manifest.segments.len(),
            postings: n,
        })
    }
    pub fn search(&self, query: &str, k: usize, k1: f64, b: f64) -> Result<Vec<Hit>, Error> {
        if !k1.is_finite() || k1 < 0.0 || !b.is_finite() || !(0.0..=1.0).contains(&b) {
            return Err(Error::Invalid(
                "BM25 requires k1 >= 0 and 0 <= b <= 1".into(),
            ));
        }
        if k == 0 {
            return Ok(Vec::new());
        }
        let tokens = self.manifest.tokenizer.tokenize(query);
        let mut qtf = BTreeMap::<String, u32>::new();
        for t in tokens {
            *qtf.entry(t).or_default() += 1;
        }
        let n = self.manifest.documents.len() as f64;
        let avg = if n == 0.0 {
            0.0
        } else {
            self.manifest.lengths.iter().sum::<u64>() as f64 / n
        };
        let mut scores = BTreeMap::<u64, BTreeMap<String, f64>>::new();
        let mut df_cache = BTreeMap::new();
        for term in qtf.keys() {
            if self.manifest.term_ids.contains_key(term) {
                df_cache.insert(term.clone(), self.document_frequency(term)? as f64);
            }
        }
        for name in &self.manifest.segments {
            let seg: Segment = serde_json::from_reader(File::open(self.dir.join(name))?)?;
            for (term, q) in &qtf {
                let Some(ps) = seg.terms.get(term) else {
                    continue;
                };
                let df = df_cache.get(term).copied().unwrap_or(0.0);
                if df == 0.0 {
                    continue;
                }
                let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
                for p in ps {
                    let dl = self
                        .manifest
                        .lengths
                        .get(p.doc_id as usize)
                        .ok_or_else(|| {
                            Error::Invalid("posting references an unknown document".into())
                        })?;
                    let norm = if avg == 0.0 {
                        1.0
                    } else {
                        1.0 - b + b * (*dl as f64) / avg
                    };
                    let score =
                        idf * (p.tf as f64 * (k1 + 1.0)) / (p.tf as f64 + k1 * norm) * (*q as f64);
                    *scores
                        .entry(p.doc_id)
                        .or_default()
                        .entry(term.clone())
                        .or_default() += score;
                }
            }
        }
        let mut heap = BinaryHeap::new();
        for (doc, attrs) in scores {
            let score = attrs.values().sum::<f64>();
            heap.push(Ranked { doc, score, attrs });
            if heap.len() > k {
                heap.pop();
            }
        }
        let mut hits = Vec::with_capacity(heap.len());
        for r in heap {
            let id = self
                .manifest
                .documents
                .get(r.doc as usize)
                .ok_or_else(|| Error::Invalid("posting references an unknown document".into()))?
                .clone();
            hits.push(Hit {
                id,
                score: r.score,
                attribution: r
                    .attrs
                    .into_iter()
                    .map(|(term, score)| Attribution { term, score })
                    .collect(),
            });
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        Ok(hits)
    }
    fn document_frequency(&self, term: &str) -> Result<u64, Error> {
        let mut n = 0;
        for name in &self.manifest.segments {
            let seg: Segment = serde_json::from_reader(File::open(self.dir.join(name))?)?;
            if let Some(p) = seg.terms.get(term) {
                n += p.len() as u64;
            }
        }
        Ok(n)
    }
}
struct Ranked {
    doc: u64,
    score: f64,
    attrs: BTreeMap<String, f64>,
}
impl PartialEq for Ranked {
    fn eq(&self, o: &Self) -> bool {
        self.doc == o.doc && self.score == o.score
    }
}
impl Eq for Ranked {}
impl PartialOrd for Ranked {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Ranked {
    fn cmp(&self, o: &Self) -> Ordering {
        self.score
            .total_cmp(&o.score)
            .then_with(|| o.doc.cmp(&self.doc))
    }
}

pub fn append_jsonl(
    _input: impl AsRef<Path>,
    _dir: impl AsRef<Path>,
    _options: &BuildOptions,
) -> Result<Manifest, Error> {
    Err(Error::Invalid(
        "append is not supported; build a new index atomically".into(),
    ))
}
