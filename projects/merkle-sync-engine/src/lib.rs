use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, Write};

pub const FORMAT_VERSION: u32 = 1;
const LEAF_DOMAIN: &[u8] = b"merkle-sync/v1/leaf\0";
const NODE_DOMAIN: &[u8] = b"merkle-sync/v1/node\0";
const EMPTY_DOMAIN: &[u8] = b"merkle-sync/v1/empty\0";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Record {
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Limits {
    pub max_records: usize,
    pub max_key_bytes: usize,
    pub max_value_bytes: usize,
    pub max_input_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_records: 10_000_000,
            max_key_bytes: 1 << 20,
            max_value_bytes: 16 << 20,
            max_input_bytes: 1 << 40,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub version: u32,
    pub fanout: usize,
    pub count: usize,
    pub root: String,
    pub levels: Vec<Vec<String>>,
    pub records: Vec<Record>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Put {
        key: String,
        value: serde_json::Value,
    },
    Delete {
        key: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PatchPlan {
    pub version: u32,
    pub source_root: String,
    pub target_root: String,
    pub subtree_requests: Vec<SubtreeRequest>,
    pub operations: Vec<Operation>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtreeRequest {
    pub level: usize,
    pub index: usize,
    pub hash: String,
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::Invalid(e) => write!(f, "invalid input: {e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

pub fn ingest_jsonl<R: BufRead>(
    reader: R,
    fanout: usize,
    limits: &Limits,
) -> Result<Manifest, Error> {
    if !(2..=256).contains(&fanout) {
        return Err(Error::Invalid("fanout must be between 2 and 256".into()));
    }
    let mut records = Vec::new();
    let mut bytes = 0usize;
    for line in reader.lines() {
        let line = line?;
        bytes = bytes
            .checked_add(line.len().saturating_add(1))
            .ok_or_else(|| Error::Invalid("input byte count overflow".into()))?;
        if bytes > limits.max_input_bytes {
            return Err(Error::Invalid("input byte limit exceeded".into()));
        }
        if line.trim().is_empty() {
            continue;
        }
        let record: Record = serde_json::from_str(&line)?;
        if record.key.len() > limits.max_key_bytes {
            return Err(Error::Invalid("key byte limit exceeded".into()));
        }
        if serde_json::to_vec(&record.value)?.len() > limits.max_value_bytes {
            return Err(Error::Invalid("value byte limit exceeded".into()));
        }
        if records.len() == limits.max_records {
            return Err(Error::Invalid("record limit exceeded".into()));
        }
        records.push(record);
    }
    build_manifest(records, fanout)
}

pub fn build_manifest(mut records: Vec<Record>, fanout: usize) -> Result<Manifest, Error> {
    if !(2..=256).contains(&fanout) {
        return Err(Error::Invalid("fanout must be between 2 and 256".into()));
    }
    records.sort_by(|a, b| a.key.cmp(&b.key));
    for pair in records.windows(2) {
        if pair[0].key == pair[1].key {
            return Err(Error::Invalid(format!("duplicate key: {}", pair[0].key)));
        }
    }
    let mut level: Vec<String> = records.iter().map(leaf_hash).collect();
    let mut levels = vec![level.clone()];
    while level.len() > 1 {
        level = level.chunks(fanout).map(node_hash).collect();
        levels.push(level.clone());
    }
    let root = level.first().cloned().unwrap_or_else(empty_hash);
    Ok(Manifest {
        version: FORMAT_VERSION,
        fanout,
        count: records.len(),
        root,
        levels,
        records,
    })
}

pub fn validate_manifest(m: &Manifest) -> Result<(), Error> {
    if m.version != FORMAT_VERSION {
        return Err(Error::Invalid(format!(
            "unsupported manifest version {}",
            m.version
        )));
    }
    let expected = build_manifest(m.records.clone(), m.fanout)?;
    if &expected != m {
        return Err(Error::Invalid(
            "manifest commitment or index data is inconsistent".into(),
        ));
    }
    Ok(())
}

pub fn compare(source: &Manifest, target: &Manifest) -> Result<PatchPlan, Error> {
    validate_manifest(source)?;
    validate_manifest(target)?;
    if source.fanout != target.fanout {
        return Err(Error::Invalid(
            "manifests use different fanout values".into(),
        ));
    }
    let mut requests = Vec::new();
    if source.root != target.root {
        let max_level = source.levels.len().max(target.levels.len());
        for level in (0..max_level).rev() {
            let src = source.levels.get(level);
            let dst = target.levels.get(level);
            let n = src.map_or(0, Vec::len).max(dst.map_or(0, Vec::len));
            for index in 0..n {
                let a = src.and_then(|v| v.get(index));
                let b = dst.and_then(|v| v.get(index));
                if a != b {
                    if let Some(hash) = b {
                        requests.push(SubtreeRequest {
                            level,
                            index,
                            hash: hash.clone(),
                        });
                    }
                }
            }
        }
    }
    let mut operations = Vec::new();
    let mut i = 0;
    let mut j = 0;
    while i < source.records.len() || j < target.records.len() {
        match (source.records.get(i), target.records.get(j)) {
            (Some(a), Some(b)) if a.key == b.key => {
                if a.value != b.value {
                    operations.push(Operation::Put {
                        key: b.key.clone(),
                        value: b.value.clone(),
                    });
                }
                i += 1;
                j += 1;
            }
            (Some(a), Some(b)) if a.key < b.key => {
                operations.push(Operation::Delete { key: a.key.clone() });
                i += 1;
            }
            (Some(_), Some(b)) => {
                operations.push(Operation::Put {
                    key: b.key.clone(),
                    value: b.value.clone(),
                });
                j += 1;
            }
            (Some(a), None) => {
                operations.push(Operation::Delete { key: a.key.clone() });
                i += 1;
            }
            (None, Some(b)) => {
                operations.push(Operation::Put {
                    key: b.key.clone(),
                    value: b.value.clone(),
                });
                j += 1;
            }
            (None, None) => break,
        }
    }
    Ok(PatchPlan {
        version: FORMAT_VERSION,
        source_root: source.root.clone(),
        target_root: target.root.clone(),
        subtree_requests: requests,
        operations,
    })
}

pub fn apply_patch(source: &Manifest, patch: &PatchPlan) -> Result<Manifest, Error> {
    validate_manifest(source)?;
    if patch.version != FORMAT_VERSION || patch.source_root != source.root {
        return Err(Error::Invalid(
            "patch version or source root mismatch".into(),
        ));
    }
    let mut records = source.records.clone();
    for op in &patch.operations {
        match op {
            Operation::Put { key, value } => match records.binary_search_by(|r| r.key.cmp(key)) {
                Ok(i) => records[i].value = value.clone(),
                Err(i) => records.insert(
                    i,
                    Record {
                        key: key.clone(),
                        value: value.clone(),
                    },
                ),
            },
            Operation::Delete { key } => {
                if let Ok(i) = records.binary_search_by(|r| r.key.cmp(key)) {
                    records.remove(i);
                } else {
                    return Err(Error::Invalid(format!(
                        "delete references missing key: {key}"
                    )));
                }
            }
        }
    }
    let result = build_manifest(records, source.fanout)?;
    if result.root != patch.target_root {
        return Err(Error::Invalid("patch target root mismatch".into()));
    }
    Ok(result)
}

pub fn write_manifest<W: Write>(mut writer: W, manifest: &Manifest) -> Result<(), Error> {
    validate_manifest(manifest)?;
    serde_json::to_writer(&mut writer, manifest)?;
    writer.write_all(b"\n")?;
    Ok(())
}
pub fn read_manifest<R: std::io::Read>(reader: R) -> Result<Manifest, Error> {
    let m: Manifest = serde_json::from_reader(reader)?;
    validate_manifest(&m)?;
    Ok(m)
}

fn leaf_hash(r: &Record) -> String {
    let mut h = Sha256::new();
    h.update(LEAF_DOMAIN);
    h.update((r.key.len() as u64).to_be_bytes());
    h.update(r.key.as_bytes());
    let value = serde_json::to_vec(&r.value).expect("JSON value serialization is infallible");
    h.update((value.len() as u64).to_be_bytes());
    h.update(value);
    hex::encode(h.finalize())
}
fn node_hash(children: &[String]) -> String {
    let mut h = Sha256::new();
    h.update(NODE_DOMAIN);
    h.update((children.len() as u64).to_be_bytes());
    for child in children {
        let bytes = hex::decode(child).expect("internal digest is hex");
        h.update(bytes);
    }
    hex::encode(h.finalize())
}
fn empty_hash() -> String {
    hex::encode(Sha256::digest(EMPTY_DOMAIN))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn records(n: usize) -> Vec<Record> {
        (0..n)
            .map(|i| Record {
                key: format!("k{i:06}"),
                value: serde_json::json!({"n":i}),
            })
            .collect()
    }
    #[test]
    fn deterministic_diff_and_apply_only_transfer_change() {
        let a = build_manifest(records(4096), 8).unwrap();
        let mut b = records(4096);
        b[2048].value = serde_json::json!({"n":"changed"});
        let b = build_manifest(b, 8).unwrap();
        let plan = compare(&a, &b).unwrap();
        assert_eq!(plan.operations.len(), 1);
        assert!(plan.subtree_requests.len() < a.records.len());
        assert_eq!(apply_patch(&a, &plan).unwrap(), b);
        assert!(compare(&a, &a).unwrap().operations.is_empty());
        assert!(compare(&a, &a).unwrap().subtree_requests.is_empty());
    }
    #[test]
    fn duplicate_and_limits_are_reported() {
        let dup = vec![
            Record {
                key: "x".into(),
                value: serde_json::json!(1),
            },
            Record {
                key: "x".into(),
                value: serde_json::json!(2),
            },
        ];
        assert!(build_manifest(dup, 4).is_err());
        let limits = Limits {
            max_records: 1,
            ..Limits::default()
        };
        let input = b"{\"key\":\"a\",\"value\":1}\n{\"key\":\"b\",\"value\":2}\n";
        assert!(ingest_jsonl(&input[..], 4, &limits).is_err());
    }
}
