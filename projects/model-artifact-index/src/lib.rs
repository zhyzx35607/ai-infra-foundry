use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRecord {
    pub path: String,
    pub size: u64,
    pub modified_ns: u128,
    pub sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    MalformedManifest,
    MissingShard,
    ByteLimit,
    DepthLimit,
    SymlinkSkipped,
    SymlinkLoop,
    Unreadable,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: DiagnosticKind,
    pub path: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub files: Vec<FileRecord>,
    pub manifests: BTreeMap<String, Manifest>,
    pub diagnostics: Vec<Diagnostic>,
    pub reused_hashes: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "format", content = "document", rename_all = "snake_case")]
pub enum Manifest {
    ShardIndex(ShardIndex),
    Config(ConfigManifest),
    ModelIndex(ModelIndexManifest),
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShardIndex {
    pub weight_map: BTreeMap<String, String>,
    #[serde(default)]
    pub metadata: BTreeMap<String, serde_json::Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigManifest {
    #[serde(flatten)]
    pub fields: BTreeMap<String, serde_json::Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelIndexManifest {
    #[serde(flatten)]
    pub fields: BTreeMap<String, serde_json::Value>,
}
#[derive(Clone, Debug)]
pub struct ScanOptions {
    pub max_depth: usize,
    pub max_bytes: u64,
    pub follow_symlinks: bool,
    pub chunk_size: usize,
}
impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_depth: 32,
            max_bytes: 1 << 40,
            follow_symlinks: false,
            chunk_size: 64 * 1024,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Index {
    pub files: BTreeMap<String, FileRecord>,
}
impl Index {
    pub fn empty() -> Self {
        Self {
            files: BTreeMap::new(),
        }
    }
    pub fn load(p: &Path) -> io::Result<Self> {
        if !p.exists() {
            return Ok(Self::empty());
        }
        serde_json::from_slice(&fs::read(p)?).map_err(io::Error::other)
    }
    pub fn save(&self, p: &Path) -> io::Result<()> {
        fs::write(
            p,
            serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )
    }
}

pub fn scan(root: &Path, previous: &Index, opts: &ScanOptions) -> io::Result<(Report, Index)> {
    if opts.chunk_size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "chunk size must be positive",
        ));
    }
    let root = fs::canonicalize(root)?;
    let mut paths = Vec::new();
    let mut diagnostics = Vec::new();
    let mut visited = BTreeSet::new();
    walk(
        &root,
        &root,
        0,
        opts,
        &mut visited,
        &mut paths,
        &mut diagnostics,
    )?;
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    let mut files = Vec::new();
    let mut manifests = BTreeMap::new();
    let mut reused = 0;
    let mut total = 0u64;
    for (path, full) in paths {
        let meta = match fs::metadata(&full) {
            Ok(m) => m,
            Err(e) => {
                diagnostics.push(diag(DiagnosticKind::Unreadable, &path, e.to_string()));
                continue;
            }
        };
        let size = meta.len();
        if total.saturating_add(size) > opts.max_bytes {
            diagnostics.push(diag(
                DiagnosticKind::ByteLimit,
                &path,
                format!("scan byte limit {} exceeded", opts.max_bytes),
            ));
            break;
        }
        total += size;
        let modified_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let record = if let Some(old) = previous
            .files
            .get(&path)
            .filter(|r| r.size == size && r.modified_ns == modified_ns)
        {
            reused += 1;
            old.clone()
        } else {
            FileRecord {
                path: path.clone(),
                size,
                modified_ns,
                sha256: hash_file(&full, opts.chunk_size)?,
            }
        };
        if is_manifest(&path) {
            match parse_manifest(&path, &full) {
                Ok(Some(m)) => {
                    manifests.insert(path.clone(), m);
                }
                Ok(None) => {}
                Err(e) => diagnostics.push(diag(DiagnosticKind::MalformedManifest, &path, e)),
            }
        }
        files.push(record);
    }
    let names: BTreeSet<_> = files.iter().map(|f| f.path.as_str()).collect();
    for (manifest, value) in &manifests {
        for reference in shard_refs(value) {
            if safe_reference(&reference).is_none() || !names.contains(reference.as_str()) {
                diagnostics.push(diag(
                    DiagnosticKind::MissingShard,
                    manifest,
                    format!("referenced shard not found: {reference}"),
                ));
            }
        }
    }
    diagnostics.sort_by(|a, b| (&a.path, &a.kind, &a.message).cmp(&(&b.path, &b.kind, &b.message)));
    let next = Index {
        files: files.iter().cloned().map(|f| (f.path.clone(), f)).collect(),
    };
    Ok((
        Report {
            files,
            manifests,
            diagnostics,
            reused_hashes: reused,
        },
        next,
    ))
}
fn diag(kind: DiagnosticKind, path: &str, message: String) -> Diagnostic {
    Diagnostic {
        kind,
        path: path.into(),
        message,
    }
}
fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    o: &ScanOptions,
    seen: &mut BTreeSet<PathBuf>,
    out: &mut Vec<(String, PathBuf)>,
    ds: &mut Vec<Diagnostic>,
) -> io::Result<()> {
    if depth > o.max_depth {
        ds.push(diag(
            DiagnosticKind::DepthLimit,
            &rel(root, dir),
            format!("maximum depth {} exceeded", o.max_depth),
        ));
        return Ok(());
    }
    let canonical = match fs::canonicalize(dir) {
        Ok(p) => p,
        Err(e) => {
            ds.push(diag(
                DiagnosticKind::Unreadable,
                &rel(root, dir),
                e.to_string(),
            ));
            return Ok(());
        }
    };
    if !seen.insert(canonical) {
        ds.push(diag(
            DiagnosticKind::SymlinkLoop,
            &rel(root, dir),
            "directory already visited".into(),
        ));
        return Ok(());
    }
    let mut entries = match fs::read_dir(dir) {
        Ok(r) => r.filter_map(Result::ok).collect::<Vec<_>>(),
        Err(e) => {
            ds.push(diag(
                DiagnosticKind::Unreadable,
                &rel(root, dir),
                e.to_string(),
            ));
            return Ok(());
        }
    };
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let ty = match e.file_type() {
            Ok(t) => t,
            Err(err) => {
                ds.push(diag(
                    DiagnosticKind::Unreadable,
                    &rel(root, &p),
                    err.to_string(),
                ));
                continue;
            }
        };
        if ty.is_symlink() {
            if !o.follow_symlinks {
                ds.push(diag(
                    DiagnosticKind::SymlinkSkipped,
                    &rel(root, &p),
                    "symlink traversal disabled".into(),
                ));
                continue;
            }
            match fs::metadata(&p) {
                Ok(m) if m.is_dir() => walk(root, &p, depth + 1, o, seen, out, ds)?,
                Ok(m) if m.is_file() => out.push((rel(root, &p), p)),
                Ok(_) => {}
                Err(err) => ds.push(diag(
                    DiagnosticKind::Unreadable,
                    &rel(root, &p),
                    err.to_string(),
                )),
            }
            continue;
        }
        if ty.is_dir() {
            walk(root, &p, depth + 1, o, seen, out, ds)?
        } else if ty.is_file() {
            out.push((rel(root, &p), p));
        }
    }
    Ok(())
}
fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .components()
        .filter_map(|c| {
            if let Component::Normal(x) = c {
                Some(x.to_string_lossy())
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}
fn is_manifest(p: &str) -> bool {
    p.ends_with("model.safetensors.index.json")
        || p.ends_with("pytorch_model.bin.index.json")
        || p.ends_with("config.json")
        || p.ends_with("model_index.json")
}
fn parse_manifest(path: &str, full: &Path) -> Result<Option<Manifest>, String> {
    let bytes = fs::read(full).map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let parsed = if path.ends_with(".index.json") {
        let doc: ShardIndex = serde_json::from_value(value).map_err(|e| e.to_string())?;
        Manifest::ShardIndex(doc)
    } else if path.ends_with("config.json") {
        let doc: ConfigManifest = serde_json::from_value(value).map_err(|e| e.to_string())?;
        Manifest::Config(doc)
    } else {
        let doc: ModelIndexManifest = serde_json::from_value(value).map_err(|e| e.to_string())?;
        Manifest::ModelIndex(doc)
    };
    Ok(Some(parsed))
}
fn safe_reference(s: &str) -> Option<String> {
    let p = Path::new(s);
    if p.as_os_str().is_empty()
        || p.is_absolute()
        || p.components().any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    Some(
        p.components()
            .filter_map(|c| {
                if let Component::Normal(x) = c {
                    Some(x.to_string_lossy())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("/"),
    )
}
fn shard_refs(m: &Manifest) -> Vec<String> {
    match m {
        Manifest::ShardIndex(d) => d
            .weight_map
            .values()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}
fn hash_file(path: &Path, chunk: usize) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0; chunk];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}
pub fn verify(report: &Report) -> bool {
    report.diagnostics.iter().all(|d| {
        !matches!(
            d.kind,
            DiagnosticKind::MalformedManifest
                | DiagnosticKind::MissingShard
                | DiagnosticKind::ByteLimit
                | DiagnosticKind::DepthLimit
                | DiagnosticKind::Unreadable
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    #[test]
    fn typed_manifests_and_incremental_hashing() {
        let t = tempdir().unwrap();
        fs::write(
            t.path().join("model.safetensors.index.json"),
            r#"{"weight_map":{"a":"part-1.safetensors","b":"missing.safetensors"}}"#,
        )
        .unwrap();
        fs::write(t.path().join("part-1.safetensors"), b"weights").unwrap();
        let o = ScanOptions::default();
        let (r, i) = scan(t.path(), &Index::empty(), &o).unwrap();
        assert!(matches!(
            r.manifests.values().next(),
            Some(Manifest::ShardIndex(_))
        ));
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::MissingShard));
        assert!(!verify(&r));
        let (r2, _) = scan(t.path(), &i, &o).unwrap();
        assert_eq!(r2.reused_hashes, 2);
    }
    #[test]
    fn malformed_manifest_and_limits_are_reported() {
        let t = tempdir().unwrap();
        fs::write(t.path().join("config.json"), b"{").unwrap();
        fs::write(t.path().join("x"), b"1234").unwrap();
        let o = ScanOptions {
            max_bytes: 1,
            ..ScanOptions::default()
        };
        let (r, _) = scan(t.path(), &Index::empty(), &o).unwrap();
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::MalformedManifest));
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::ByteLimit));
        assert!(!verify(&r));
    }
    #[test]
    fn output_order_is_deterministic() {
        let t = tempdir().unwrap();
        fs::write(t.path().join("z"), b"z").unwrap();
        fs::write(t.path().join("a"), b"a").unwrap();
        let (r, _) = scan(t.path(), &Index::empty(), &ScanOptions::default()).unwrap();
        assert_eq!(
            r.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            ["a", "z"]
        );
        assert_eq!(
            serde_json::to_vec(&r).unwrap(),
            serde_json::to_vec(&r).unwrap()
        );
    }
}
