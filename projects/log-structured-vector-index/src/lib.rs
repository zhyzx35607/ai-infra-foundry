use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const SEGMENT_MAGIC: &[u8; 8] = b"LVSEG001";
const FORMAT_VERSION: u32 = 1;
const HEADER_SIZE: u64 = 20;

#[derive(Debug)]
pub enum IndexError {
    Io(io::Error),
    Json(serde_json::Error),
    Corruption { path: PathBuf, offset: u64 },
    Invalid(String),
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json(e) => write!(f, "serialization error: {e}"),
            Self::Corruption { path, offset } => {
                write!(f, "corruption in {} at byte {offset}", path.display())
            }
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for IndexError {}
impl From<io::Error> for IndexError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<serde_json::Error> for IndexError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}
type Result<T> = std::result::Result<T, IndexError>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VectorRecord {
    pub id: String,
    pub vector: Vec<f32>,
    pub metadata: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "record", rename_all = "snake_case")]
enum Operation {
    Upsert(VectorRecord),
    Delete(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    dimension: usize,
    next_segment: u64,
    wal_generation: u64,
    wal_offset: u64,
    segments: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SegmentData {
    version: u32,
    dimension: usize,
    records: Vec<VectorRecord>,
    tombstones: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub id: String,
    pub score: f32,
    pub metadata: serde_json::Value,
}

#[derive(Clone)]
struct Candidate(SearchHit);
impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.0.score == other.0.score && self.0.id == other.0.id
    }
}
impl Eq for Candidate {}
impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .0
            .score
            .total_cmp(&self.0.score)
            .then_with(|| other.0.id.cmp(&self.0.id))
    }
}

pub struct VectorIndex {
    root: PathBuf,
    manifest: Manifest,
}

impl VectorIndex {
    pub fn open(path: impl AsRef<Path>, dimension: usize) -> Result<Self> {
        if dimension == 0 {
            return Err(IndexError::Invalid("dimension must be positive".into()));
        }
        let root = path.as_ref().to_path_buf();
        fs::create_dir_all(root.join("segments"))?;
        let manifest_path = root.join("MANIFEST");
        let manifest = if manifest_path.exists() {
            let parsed: Manifest = serde_json::from_reader(File::open(&manifest_path)?)?;
            if parsed.version != FORMAT_VERSION || parsed.dimension != dimension {
                return Err(IndexError::Invalid(
                    "manifest version or vector dimension mismatch".into(),
                ));
            }
            parsed
        } else {
            let manifest = Manifest {
                version: FORMAT_VERSION,
                dimension,
                next_segment: 0,
                wal_generation: 0,
                wal_offset: 0,
                segments: Vec::new(),
            };
            write_manifest(&root, &manifest)?;
            manifest
        };
        let mut index = Self { root, manifest };
        index.recover()?;
        Ok(index)
    }

    pub fn dimension(&self) -> usize {
        self.manifest.dimension
    }

    pub fn append(
        &mut self,
        id: impl Into<String>,
        vector: Vec<f32>,
        metadata: serde_json::Value,
    ) -> Result<()> {
        self.validate_vector(&vector)?;
        self.append_op(Operation::Upsert(VectorRecord {
            id: id.into(),
            vector,
            metadata,
        }))
    }

    pub fn delete(&mut self, id: impl Into<String>) -> Result<()> {
        self.append_op(Operation::Delete(id.into()))
    }

    fn append_op(&mut self, operation: Operation) -> Result<()> {
        let payload = serde_json::to_vec(&operation)?;
        if payload.len() > u32::MAX as usize {
            return Err(IndexError::Invalid("record exceeds maximum size".into()));
        }
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.wal_path())?;
        log.write_all(&(payload.len() as u32).to_le_bytes())?;
        log.write_all(&crc32(&payload).to_le_bytes())?;
        log.write_all(&payload)?;
        log.sync_all()?;
        // Publish a durable immutable delta after its WAL record is synced.
        let mut delta = State::default();
        apply_operation(&mut delta, operation);
        let name = format!("segment-{:020}.bin", self.manifest.next_segment);
        write_segment(
            &self.root.join("segments").join(&name),
            &SegmentData {
                version: FORMAT_VERSION,
                dimension: self.manifest.dimension,
                records: delta.records.into_values().collect(),
                tombstones: delta.tombstones.into_iter().collect(),
            },
        )?;
        let mut next = self.manifest.clone();
        next.next_segment += 1;
        next.segments.push(name);
        write_manifest(&self.root, &next)?;
        self.manifest = next;
        Ok(())
    }

    pub fn recover(&mut self) -> Result<usize> {
        let path = self.wal_path();
        if !path.exists() {
            return Ok(0);
        }
        let mut file = OpenOptions::new().read(true).write(true).open(&path)?;
        let file_len = file.metadata()?.len();
        let mut offset = self.manifest.wal_offset;
        if file_len < offset {
            return Err(IndexError::Corruption { path, offset: 0 });
        }
        let mut applied = 0;
        let mut operations = Vec::new();
        while offset < file_len {
            if file_len - offset < 8 {
                file.set_len(offset)?;
                break;
            }
            file.seek(SeekFrom::Start(offset))?;
            let mut header = [0u8; 8];
            file.read_exact(&mut header)?;
            let len = u32::from_le_bytes(header[0..4].try_into().unwrap()) as u64;
            let expected_crc = u32::from_le_bytes(header[4..8].try_into().unwrap());
            let end = offset.saturating_add(8).saturating_add(len);
            if end > file_len {
                file.set_len(offset)?;
                break;
            }
            let mut payload = vec![0; len as usize];
            file.read_exact(&mut payload)?;
            if crc32(&payload) != expected_crc {
                return Err(IndexError::Corruption { path, offset });
            }
            let operation: Operation =
                serde_json::from_slice(&payload).map_err(|_| IndexError::Corruption {
                    path: path.clone(),
                    offset,
                })?;
            if let Operation::Upsert(record) = &operation {
                self.validate_vector(&record.vector)?;
            }
            operations.push(operation);
            offset = end;
        }
        let mut state = self.load_state()?;
        for operation in operations {
            apply_operation(&mut state, operation);
            applied += 1;
        }
        if applied > 0 {
            self.publish_state(state)?;
        }
        Ok(applied)
    }

    pub fn search(&self, query: &[f32], k: usize) -> Result<Vec<SearchHit>> {
        self.validate_vector(query)?;
        if k == 0 {
            return Ok(Vec::new());
        }
        let state = self.load_state()?;
        let mut heap = BinaryHeap::new();
        for (id, record) in state.records {
            if state.tombstones.contains(&id) {
                continue;
            }
            let score = dot(query, &record.vector);
            let candidate = Candidate(SearchHit {
                id,
                score,
                metadata: record.metadata,
            });
            if heap.len() < k {
                heap.push(candidate);
            } else if candidate.cmp(heap.peek().unwrap()) == Ordering::Greater {
                heap.pop();
                heap.push(candidate);
            }
        }
        let mut hits: Vec<_> = heap.into_iter().map(|c| c.0).collect();
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        Ok(hits)
    }

    pub fn inspect(&self) -> Result<(usize, usize, usize)> {
        let state = self.load_state()?;
        let live = state
            .records
            .keys()
            .filter(|id| !state.tombstones.contains(*id))
            .count();
        Ok((self.manifest.segments.len(), live, state.tombstones.len()))
    }

    pub fn compact(&mut self) -> Result<bool> {
        if self.manifest.segments.len() <= 1 {
            return Ok(false);
        }
        let mut state = self.load_state()?;
        state.records.retain(|id, _| !state.tombstones.contains(id));
        state.tombstones.clear();
        self.publish_state(state)?;
        Ok(true)
    }

    pub fn compact_now(&mut self) -> Result<()> {
        let mut state = self.load_state()?;
        state.records.retain(|id, _| !state.tombstones.contains(id));
        state.tombstones.clear();
        self.publish_state(state)
    }

    fn validate_vector(&self, vector: &[f32]) -> Result<()> {
        if vector.len() != self.manifest.dimension || vector.iter().any(|v| !v.is_finite()) {
            return Err(IndexError::Invalid(format!(
                "vector must contain {} finite values",
                self.manifest.dimension
            )));
        }
        Ok(())
    }

    fn load_state(&self) -> Result<State> {
        let mut state = State::default();
        for name in &self.manifest.segments {
            let path = self.root.join("segments").join(name);
            let segment = read_segment(&path)?;
            if segment.version != FORMAT_VERSION || segment.dimension != self.manifest.dimension {
                return Err(IndexError::Corruption { path, offset: 0 });
            }
            for record in segment.records {
                state.tombstones.remove(&record.id);
                state.records.insert(record.id.clone(), record);
            }
            for id in segment.tombstones {
                state.records.remove(&id);
                state.tombstones.insert(id);
            }
        }
        Ok(state)
    }

    fn publish_state(&mut self, state: State) -> Result<()> {
        let id = self.manifest.next_segment;
        let name = format!("segment-{id:020}.bin");
        let segment = SegmentData {
            version: FORMAT_VERSION,
            dimension: self.manifest.dimension,
            records: state.records.into_values().collect(),
            tombstones: state.tombstones.into_iter().collect(),
        };
        write_segment(&self.root.join("segments").join(&name), &segment)?;
        let mut next = Manifest {
            version: FORMAT_VERSION,
            dimension: self.manifest.dimension,
            next_segment: id + 1,
            wal_generation: self.manifest.wal_generation + 1,
            wal_offset: 0,
            segments: vec![name],
        };
        // A snapshot represents the fully replayed state, so older segment files can be retired after manifest publication.
        write_manifest(&self.root, &next)?;
        let old = std::mem::replace(&mut self.manifest, next.clone());
        self.reset_wal()?;
        for old_name in old.segments {
            if !next.segments.contains(&old_name) {
                let _ = fs::remove_file(self.root.join("segments").join(old_name));
            }
        }
        self.reset_wal()?;
        Ok(())
    }

    fn reset_wal(&mut self) -> Result<()> {
        let temp = self.wal_path_for(self.manifest.wal_generation);
        let staging = self.root.join("wal.next");
        {
            let file = File::create(&staging)?;
            file.sync_all()?;
        }
        fs::rename(&staging, &temp)?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    fn wal_path(&self) -> PathBuf {
        self.wal_path_for(self.manifest.wal_generation)
    }
    fn wal_path_for(&self, generation: u64) -> PathBuf {
        self.root.join(format!("wal-{generation:020}.log"))
    }
}

#[derive(Default)]
struct State {
    records: HashMap<String, VectorRecord>,
    tombstones: HashSet<String>,
}
fn apply_operation(state: &mut State, operation: Operation) {
    match operation {
        Operation::Upsert(record) => {
            state.tombstones.remove(&record.id);
            state.records.insert(record.id.clone(), record);
        }
        Operation::Delete(id) => {
            state.records.remove(&id);
            state.tombstones.insert(id);
        }
    }
}
fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn write_manifest(root: &Path, manifest: &Manifest) -> Result<()> {
    let bytes = serde_json::to_vec(manifest)?;
    let temp = root.join("MANIFEST.tmp");
    {
        let mut f = File::create(&temp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    fs::rename(&temp, root.join("MANIFEST"))?;
    File::open(root)?.sync_all()?;
    Ok(())
}

fn write_segment(path: &Path, segment: &SegmentData) -> Result<()> {
    let payload = serde_json::to_vec(segment)?;
    let mut file = File::create(path)?;
    file.write_all(SEGMENT_MAGIC)?;
    file.write_all(&FORMAT_VERSION.to_le_bytes())?;
    file.write_all(&(payload.len() as u32).to_le_bytes())?;
    file.write_all(&crc32(&payload).to_le_bytes())?;
    file.write_all(&payload)?;
    file.sync_all()?;
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn read_segment(path: &Path) -> Result<SegmentData> {
    let mut file = File::open(path)?;
    let mut header = [0u8; HEADER_SIZE as usize];
    file.read_exact(&mut header)
        .map_err(|_| IndexError::Corruption {
            path: path.to_path_buf(),
            offset: 0,
        })?;
    if &header[..8] != SEGMENT_MAGIC
        || u32::from_le_bytes(header[8..12].try_into().unwrap()) != FORMAT_VERSION
    {
        return Err(IndexError::Corruption {
            path: path.to_path_buf(),
            offset: 0,
        });
    }
    let len = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    let checksum = u32::from_le_bytes(header[16..20].try_into().unwrap());
    let mut payload = vec![0; len];
    file.read_exact(&mut payload)
        .map_err(|_| IndexError::Corruption {
            path: path.to_path_buf(),
            offset: HEADER_SIZE,
        })?;
    if crc32(&payload) != checksum {
        return Err(IndexError::Corruption {
            path: path.to_path_buf(),
            offset: HEADER_SIZE,
        });
    }
    serde_json::from_slice(&payload).map_err(|_| IndexError::Corruption {
        path: path.to_path_buf(),
        offset: HEADER_SIZE,
    })
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn crash_reopen_deletion_and_compaction_match_exact_search() {
        let dir = tempdir().unwrap();
        let mut index = VectorIndex::open(dir.path(), 2).unwrap();
        let vectors = vec![
            ("a", vec![1.0, 0.0]),
            ("b", vec![0.0, 1.0]),
            ("c", vec![0.7, 0.7]),
        ];
        for (id, vector) in &vectors {
            index
                .append(*id, vector.clone(), serde_json::json!({"source":"test"}))
                .unwrap();
        }
        index.delete("b").unwrap();
        drop(index);
        let mut index = VectorIndex::open(dir.path(), 2).unwrap();
        let query = [1.0, 0.25];
        let before = index.search(&query, 10).unwrap();
        assert!(!before.iter().any(|hit| hit.id == "b"));
        let exact: Vec<_> = vectors
            .iter()
            .filter(|(id, _)| *id != "b")
            .map(|(id, vector)| (id, dot(&query, vector)))
            .collect();
        let expected: Vec<_> = {
            let mut values = exact;
            values.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            values.into_iter().map(|(id, _)| id.to_string()).collect()
        };
        assert_eq!(
            before.iter().map(|hit| hit.id.clone()).collect::<Vec<_>>(),
            expected
        );
        index.compact_now().unwrap();
        assert_eq!(
            before.iter().map(|hit| hit.id.clone()).collect::<Vec<_>>(),
            index
                .search(&query, 10)
                .unwrap()
                .iter()
                .map(|hit| hit.id.clone())
                .collect::<Vec<_>>()
        );
        drop(index);
        let reopened = VectorIndex::open(dir.path(), 2).unwrap();
        assert_eq!(
            before.iter().map(|hit| hit.id.clone()).collect::<Vec<_>>(),
            reopened
                .search(&query, 10)
                .unwrap()
                .iter()
                .map(|hit| hit.id.clone())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn truncates_torn_tail_and_rejects_interior_checksum_failure() {
        let dir = tempdir().unwrap();
        let mut index = VectorIndex::open(dir.path(), 2).unwrap();
        index
            .append("one", vec![1.0, 0.0], serde_json::Value::Null)
            .unwrap();
        drop(index);
        let wal = dir.path().join("wal-00000000000000000000.log");
        OpenOptions::new()
            .append(true)
            .open(&wal)
            .unwrap()
            .write_all(&[8, 0, 0])
            .unwrap();
        let index = VectorIndex::open(dir.path(), 2).unwrap();
        assert_eq!(index.search(&[1.0, 0.0], 1).unwrap()[0].id, "one");
        let mut bytes = fs::read(&wal).unwrap();
        bytes[4] ^= 0xff;
        fs::write(&wal, bytes).unwrap();
        assert!(VectorIndex::open(dir.path(), 2).is_err());
    }
}
