use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{self, File},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

pub const DEFAULT_MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Protocol {
    #[serde(default)]
    pub min_reader_version: u32,
    #[serde(default)]
    pub min_writer_version: u32,
    #[serde(default)]
    #[serde(rename = "readerFeatures")]
    pub reader_features: Option<Vec<String>>,
    #[serde(default)]
    #[serde(rename = "writerFeatures")]
    pub writer_features: Option<Vec<String>>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Metadata {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub format: serde_json::Value,
    #[serde(default, rename = "schemaString")]
    pub schema_string: String,
    #[serde(default)]
    pub partition_columns: Vec<String>,
    #[serde(default)]
    pub created_time: Option<i64>,
    #[serde(default)]
    pub configuration: BTreeMap<String, String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Add {
    pub path: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub partition_values: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub modification_time: i64,
    #[serde(default)]
    pub data_change: bool,
    #[serde(default)]
    pub stats: Option<String>,
    #[serde(default)]
    pub tags: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub deletion_vector: Option<serde_json::Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Remove {
    pub path: String,
    #[serde(default)]
    pub deletion_timestamp: Option<i64>,
    #[serde(default)]
    pub data_change: bool,
    #[serde(default)]
    pub extended_file_metadata: Option<bool>,
    #[serde(default)]
    pub partition_values: Option<BTreeMap<String, Option<String>>>,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub tags: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub deletion_vector: Option<serde_json::Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Transaction {
    pub app_id: String,
    pub version: i64,
    #[serde(default)]
    pub last_updated: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommitInfo {
    #[serde(flatten)]
    pub fields: BTreeMap<String, serde_json::Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DomainMetadata {
    pub domain: String,
    pub configuration: String,
    #[serde(default)]
    pub removed: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Cdc {
    pub path: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub partition_values: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub data_change: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Protocol(Protocol),
    MetaData(Metadata),
    Add(Add),
    Remove(Remove),
    Txn(Transaction),
    CommitInfo(CommitInfo),
    DomainMetadata(DomainMetadata),
    Cdc(Cdc),
    #[serde(other)]
    Unknown,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VersionedAction {
    pub version: u64,
    pub action: Action,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActiveFile {
    pub path: String,
    pub size: i64,
    pub partition_values: BTreeMap<String, Option<String>>,
    pub modification_time: i64,
    pub data_change: bool,
    pub stats: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub version: u64,
    pub protocol: Protocol,
    pub metadata: Metadata,
    pub files: Vec<ActiveFile>,
    pub transactions: BTreeMap<String, Transaction>,
}
#[derive(Debug)]
pub struct Error(pub String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
fn error(s: impl Into<String>) -> Error {
    Error(s.into())
}

fn parse_line(
    line: &[u8],
    source: &Path,
    line_number: usize,
    version: u64,
) -> Result<VersionedAction, Error> {
    let value: serde_json::Value = serde_json::from_slice(line).map_err(|e| {
        error(format!(
            "{}:{}: malformed JSON action: {e}",
            source.display(),
            line_number
        ))
    })?;
    let object = value.as_object().ok_or_else(|| {
        error(format!(
            "{}:{}: action must be a JSON object",
            source.display(),
            line_number
        ))
    })?;
    if object.len() != 1 {
        return Err(error(format!(
            "{}:{}: each action must have exactly one envelope key",
            source.display(),
            line_number
        )));
    }
    let (key, payload) = object.iter().next().unwrap();
    let action = match key.as_str() {
        "protocol" => Action::Protocol(serde_json::from_value(payload.clone()).map_err(|e| {
            error(format!(
                "{}:{}: invalid protocol action: {e}",
                source.display(),
                line_number
            ))
        })?),
        "metaData" => Action::MetaData(serde_json::from_value(payload.clone()).map_err(|e| {
            error(format!(
                "{}:{}: invalid metadata action: {e}",
                source.display(),
                line_number
            ))
        })?),
        "add" => Action::Add(serde_json::from_value(payload.clone()).map_err(|e| {
            error(format!(
                "{}:{}: invalid add action: {e}",
                source.display(),
                line_number
            ))
        })?),
        "remove" => Action::Remove(serde_json::from_value(payload.clone()).map_err(|e| {
            error(format!(
                "{}:{}: invalid remove action: {e}",
                source.display(),
                line_number
            ))
        })?),
        "txn" => Action::Txn(serde_json::from_value(payload.clone()).map_err(|e| {
            error(format!(
                "{}:{}: invalid transaction action: {e}",
                source.display(),
                line_number
            ))
        })?),
        "commitInfo" => {
            Action::CommitInfo(serde_json::from_value(payload.clone()).map_err(|e| {
                error(format!(
                    "{}:{}: invalid commitInfo action: {e}",
                    source.display(),
                    line_number
                ))
            })?)
        }
        "domainMetadata" => {
            Action::DomainMetadata(serde_json::from_value(payload.clone()).map_err(|e| {
                error(format!(
                    "{}:{}: invalid domainMetadata action: {e}",
                    source.display(),
                    line_number
                ))
            })?)
        }
        "cdc" => Action::Cdc(serde_json::from_value(payload.clone()).map_err(|e| {
            error(format!(
                "{}:{}: invalid cdc action: {e}",
                source.display(),
                line_number
            ))
        })?),
        other => {
            return Err(error(format!(
                "{}:{}: unsupported Delta action `{other}`",
                source.display(),
                line_number
            )))
        }
    };
    Ok(VersionedAction { version, action })
}

pub fn read_jsonl(
    path: &Path,
    version: u64,
    max_line_bytes: usize,
) -> Result<Vec<VersionedAction>, Error> {
    let file =
        File::open(path).map_err(|e| error(format!("cannot read {}: {e}", path.display())))?;
    let mut reader = BufReader::new(file);
    let mut actions = Vec::new();
    let mut buf = Vec::new();
    let mut line_number = 0;
    loop {
        buf.clear();
        let n = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| error(format!("{}: read failure: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        line_number += 1;
        if buf.len() > max_line_bytes {
            return Err(error(format!(
                "{}:{}: JSONL line exceeds limit of {max_line_bytes} bytes",
                path.display(),
                line_number
            )));
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        if buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        actions.push(parse_line(&buf, path, line_number, version)?);
    }
    Ok(actions)
}

fn commit_path(dir: &Path, version: u64) -> PathBuf {
    dir.join(format!("{version:020}.json"))
}
fn checkpoint_parts(dir: &Path, version: u64) -> Result<Option<Vec<PathBuf>>, Error> {
    let prefix = format!("{version:020}.checkpoint.");
    let mut parts = Vec::new();
    for e in fs::read_dir(dir).map_err(|e| error(format!("cannot list {}: {e}", dir.display())))? {
        let e = e.map_err(|e| error(e.to_string()))?;
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with(&prefix) && n.ends_with(".json") {
            let middle = &n[prefix.len()..n.len() - 5];
            if let Some((part, total)) = middle.split_once('.') {
                let p: usize = part
                    .parse()
                    .map_err(|_| error(format!("invalid checkpoint part in {n}")))?;
                let t: usize = total
                    .parse()
                    .map_err(|_| error(format!("invalid checkpoint count in {n}")))?;
                if p == 0 || t == 0 || p > t {
                    return Err(error(format!("invalid checkpoint numbering in {n}")));
                }
                parts.push((p, t, e.path()));
            }
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    parts.sort_by_key(|v| v.0);
    let total = parts[0].1;
    if parts.len() != total
        || parts
            .iter()
            .enumerate()
            .any(|(i, v)| v.0 != i + 1 || v.1 != total)
    {
        return Err(error(format!(
            "incomplete multipart checkpoint at version {version}"
        )));
    }
    Ok(Some(parts.into_iter().map(|v| v.2).collect()))
}
fn validate_protocol(p: &Protocol) -> Result<(), Error> {
    if p.min_reader_version > 3 {
        return Err(error(format!(
            "unsupported reader protocol version {} (maximum supported is 3)",
            p.min_reader_version
        )));
    }
    if p.min_writer_version > 7 {
        return Err(error(format!(
            "unsupported writer protocol version {} (maximum understood is 7)",
            p.min_writer_version
        )));
    }
    let supported: BTreeSet<&str> = [
        "appendOnly",
        "invariants",
        "checkConstraints",
        "changeDataFeed",
        "columnMapping",
        "deletionVectors",
        "timestampNtz",
        "typeWidening",
        "typeWidening-preview",
        "v2Checkpoint",
        "variantType",
        "variantType-preview",
    ]
    .into_iter()
    .collect();
    for feature in p
        .reader_features
        .iter()
        .flatten()
        .chain(p.writer_features.iter().flatten())
    {
        if !supported.contains(feature.as_str()) {
            return Err(error(format!("unsupported protocol feature `{feature}`")));
        }
    }
    Ok(())
}
pub fn resolve(table: &Path, target: u64, max_line_bytes: usize) -> Result<Snapshot, Error> {
    let log = table.join("_delta_log");
    let cp_version = checkpoint_versions(&log)?
        .into_iter()
        .filter(|version| *version <= target)
        .max();
    let start = cp_version.map_or(0, |v| v + 1);
    let mut actions = Vec::new();
    if let Some(v) = cp_version {
        for p in checkpoint_parts(&log, v)?
            .ok_or_else(|| error(format!("checkpoint {v} is missing its JSON file")))?
        {
            actions.extend(read_jsonl(&p, v, max_line_bytes)?);
        }
    }
    for v in start..=target {
        let p = commit_path(&log, v);
        if !p.is_file() {
            return Err(error(format!(
                "missing commit version {v} at {}",
                p.display()
            )));
        }
        actions.extend(read_jsonl(&p, v, max_line_bytes)?);
    }
    let mut protocol = Protocol {
        min_reader_version: 1,
        min_writer_version: 2,
        reader_features: None,
        writer_features: None,
    };
    let mut metadata: Option<Metadata> = None;
    let mut files: BTreeMap<String, ActiveFile> = BTreeMap::new();
    let mut transactions = BTreeMap::new();
    for va in actions {
        match va.action {
            Action::Protocol(p) => {
                validate_protocol(&p)?;
                protocol = p
            }
            Action::MetaData(m) => metadata = Some(m),
            Action::Add(a) => {
                files.insert(
                    a.path.clone(),
                    ActiveFile {
                        path: a.path,
                        size: a.size,
                        partition_values: a.partition_values,
                        modification_time: a.modification_time,
                        data_change: a.data_change,
                        stats: a.stats,
                    },
                );
            }
            Action::Remove(r) => {
                files.remove(&r.path);
            }
            Action::Txn(t) => {
                transactions.insert(t.app_id.clone(), t);
            }
            Action::CommitInfo(_) | Action::DomainMetadata(_) | Action::Cdc(_) => {}
            Action::Unknown => unreachable!(),
        }
    }
    let metadata = metadata
        .ok_or_else(|| error(format!("no metadata action available at version {target}")))?;
    Ok(Snapshot {
        version: target,
        protocol,
        metadata,
        files: files.into_values().collect(),
        transactions,
    })
}

fn checkpoint_versions(dir: &Path) -> Result<Vec<u64>, Error> {
    let mut versions = Vec::new();
    for entry in
        fs::read_dir(dir).map_err(|e| error(format!("cannot list {}: {e}", dir.display())))?
    {
        let entry = entry.map_err(|e| error(format!("directory entry failure: {e}")))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(prefix) = name.split_once(".checkpoint.").map(|pair| pair.0) {
            if prefix.len() == 20 && prefix.bytes().all(|b| b.is_ascii_digit()) {
                let version = prefix
                    .parse()
                    .map_err(|_| error(format!("version out of range in {name}")))?;
                versions.push(version);
            }
        }
    }
    versions.sort_unstable();
    versions.dedup();
    Ok(versions)
}
