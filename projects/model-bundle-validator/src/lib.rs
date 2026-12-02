use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
use thiserror::Error;

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_FILES: u64 = 100_000;
pub const DEFAULT_MAX_BYTES: u64 = 1 << 40;
const CHUNK_SIZE: usize = 64 * 1024;
const MAX_PATH_BYTES: usize = 4096;
const MAX_PATH_COMPONENTS: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub schema_version: u32,
    pub artifact_id: String,
    pub files: Vec<FileEntry>,
    #[serde(default)]
    pub tensors: Vec<TensorEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TensorEntry {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub file: String,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_files: u64,
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_files: DEFAULT_MAX_FILES,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Diagnostic {
    Missing {
        path: String,
    },
    Unexpected {
        path: String,
    },
    Modified {
        path: String,
        expected_size: u64,
        actual_size: u64,
        expected_sha256: String,
        actual_sha256: String,
    },
    MetadataInconsistent {
        detail: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Verification {
    pub valid: bool,
    pub artifact_id: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid manifest: {0}")]
    Invalid(String),
    #[error("safety limit exceeded: {0}")]
    Limit(String),
}

fn io_error(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_owned(),
        source,
    }
}

fn valid_rel_path(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_PATH_BYTES || s.contains('\\') {
        return false;
    }
    let p = Path::new(s);
    let mut count = 0;
    for component in p.components() {
        if !matches!(component, Component::Normal(_)) {
            return false;
        }
        count += 1;
        if count > MAX_PATH_COMPONENTS {
            return false;
        }
    }
    count > 0
}

fn artifact_id(files: &[FileEntry], tensors: &[TensorEntry]) -> String {
    // Versioned, length-delimited canonical encoding; independent of JSON formatting.
    let mut h = Sha256::new();
    h.update(b"model-artifact-manifest\0v1\0");
    for f in files {
        h.update((f.path.len() as u64).to_be_bytes());
        h.update(f.path.as_bytes());
        h.update(f.size.to_be_bytes());
        let digest = hex::decode(&f.sha256).expect("validated digest");
        h.update(digest);
    }
    h.update(b"\xfftensors\0");
    for t in tensors {
        for s in [&t.name, &t.dtype, &t.file] {
            h.update((s.len() as u64).to_be_bytes());
            h.update(s.as_bytes());
        }
        h.update((t.shape.len() as u64).to_be_bytes());
        for d in &t.shape {
            h.update(d.to_be_bytes());
        }
    }
    format!("sha256:{}", hex::encode(h.finalize()))
}

fn validate_manifest(m: &Manifest) -> Result<(), Error> {
    if m.schema_version != SCHEMA_VERSION {
        return Err(Error::Invalid(format!(
            "unsupported schema_version {}",
            m.schema_version
        )));
    }
    let mut paths = BTreeSet::new();
    for f in &m.files {
        if !valid_rel_path(&f.path) {
            return Err(Error::Invalid(format!("unsafe file path {:?}", f.path)));
        }
        if !paths.insert(f.path.as_str()) {
            return Err(Error::Invalid(format!("duplicate file path {}", f.path)));
        }
        if f.sha256.len() != 64
            || !f
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(Error::Invalid(format!("invalid sha256 for {}", f.path)));
        }
    }
    if !m.files.windows(2).all(|w| w[0].path < w[1].path) {
        return Err(Error::Invalid("files must be sorted by path".into()));
    }
    let mut tensor_names = BTreeSet::new();
    for t in &m.tensors {
        if t.name.is_empty() || t.dtype.is_empty() || !paths.contains(t.file.as_str()) {
            return Err(Error::Invalid(format!("invalid tensor claim {}", t.name)));
        }
        if !tensor_names.insert(t.name.as_str()) {
            return Err(Error::Invalid(format!("duplicate tensor name {}", t.name)));
        }
    }
    if !m.tensors.windows(2).all(|w| w[0].name < w[1].name) {
        return Err(Error::Invalid("tensors must be sorted by name".into()));
    }
    if m.artifact_id != artifact_id(&m.files, &m.tensors) {
        return Err(Error::Invalid(
            "artifact_id does not match canonical manifest contents".into(),
        ));
    }
    Ok(())
}

fn hash_file(path: &Path, ceiling: u64) -> Result<(u64, String), Error> {
    let mut file = File::open(path).map_err(|e| io_error(path, e))?;
    let mut h = Sha256::new();
    let mut n = 0u64;
    let mut buf = [0u8; CHUNK_SIZE];
    loop {
        let read = file.read(&mut buf).map_err(|e| io_error(path, e))?;
        if read == 0 {
            break;
        }
        n = n
            .checked_add(read as u64)
            .ok_or_else(|| Error::Limit("byte count overflow".into()))?;
        if n > ceiling {
            return Err(Error::Limit(format!(
                "{} exceeds byte limit",
                path.display()
            )));
        }
        h.update(&buf[..read]);
    }
    Ok((n, hex::encode(h.finalize())))
}

fn collect(root: &Path, limits: Limits) -> Result<BTreeMap<String, FileEntry>, Error> {
    let root_meta = fs::symlink_metadata(root).map_err(|e| io_error(root, e))?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err(Error::Invalid(
            "artifact root must be a real directory".into(),
        ));
    }
    let mut pending = vec![root.to_owned()];
    let mut found = BTreeMap::new();
    let mut total = 0u64;
    while let Some(dir) = pending.pop() {
        let mut entries = fs::read_dir(&dir)
            .map_err(|e| io_error(&dir, e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| io_error(&dir, e))?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| io_error(&path, e))?;
            if meta.file_type().is_symlink() {
                return Err(Error::Invalid(format!(
                    "symlink is not allowed: {}",
                    path.display()
                )));
            }
            if meta.is_dir() {
                pending.push(path);
                continue;
            }
            if !meta.is_file() {
                return Err(Error::Invalid(format!(
                    "non-regular file is not allowed: {}",
                    path.display()
                )));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|_| Error::Invalid("path escaped artifact root".into()))?;
            let rel = rel
                .to_str()
                .ok_or_else(|| Error::Invalid("non-UTF-8 artifact path".into()))?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if !valid_rel_path(&rel) {
                return Err(Error::Invalid(format!("unsafe path {}", rel)));
            }
            if found.len() as u64 >= limits.max_files {
                return Err(Error::Limit("file count exceeded".into()));
            }
            let remaining = limits.max_bytes.saturating_sub(total);
            let (size, sha256) = hash_file(&path, remaining)?;
            total = total
                .checked_add(size)
                .ok_or_else(|| Error::Limit("total byte count overflow".into()))?;
            found.insert(
                rel.clone(),
                FileEntry {
                    path: rel,
                    size,
                    sha256,
                },
            );
        }
    }
    Ok(found)
}

pub fn generate(root: &Path, tensors: Vec<TensorEntry>, limits: Limits) -> Result<Manifest, Error> {
    let files: Vec<_> = collect(root, limits)?.into_values().collect();
    let mut tensors = tensors;
    tensors.sort_by(|a, b| a.name.cmp(&b.name));
    let mut m = Manifest {
        schema_version: SCHEMA_VERSION,
        artifact_id: String::new(),
        files,
        tensors,
    };
    m.artifact_id = artifact_id(&m.files, &m.tensors);
    validate_manifest(&m)?;
    Ok(m)
}

pub fn verify(root: &Path, manifest: &Manifest, limits: Limits) -> Result<Verification, Error> {
    validate_manifest(manifest)?;
    let actual = collect(root, limits)?;
    let expected: BTreeMap<_, _> = manifest
        .files
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect();
    let mut diagnostics = Vec::new();
    for (path, want) in &expected {
        match actual.get(*path) {
            None => diagnostics.push(Diagnostic::Missing {
                path: (*path).to_owned(),
            }),
            Some(got) if got.size != want.size || got.sha256 != want.sha256 => {
                diagnostics.push(Diagnostic::Modified {
                    path: (*path).to_owned(),
                    expected_size: want.size,
                    actual_size: got.size,
                    expected_sha256: want.sha256.clone(),
                    actual_sha256: got.sha256.clone(),
                })
            }
            _ => {}
        }
    }
    for path in actual.keys() {
        if !expected.contains_key(path.as_str()) {
            diagnostics.push(Diagnostic::Unexpected { path: path.clone() });
        }
    }
    diagnostics.sort_by(|a, b| diagnostic_key(a).cmp(&diagnostic_key(b)));
    Ok(Verification {
        valid: diagnostics.is_empty(),
        artifact_id: manifest.artifact_id.clone(),
        diagnostics,
    })
}

fn diagnostic_key(d: &Diagnostic) -> (&str, u8) {
    match d {
        Diagnostic::Missing { path } => (path, 0),
        Diagnostic::Unexpected { path } => (path, 1),
        Diagnostic::Modified { path, .. } => (path, 2),
        Diagnostic::MetadataInconsistent { detail } => (detail, 3),
    }
}

pub fn parse_manifest(json: &str) -> Result<Manifest, Error> {
    let m: Manifest = serde_json::from_str(json).map_err(|e| Error::Invalid(e.to_string()))?;
    validate_manifest(&m)?;
    Ok(m)
}

/// Validate an optional tensor inventory against caller-supplied metadata extracted from formats such as safetensors.
/// The verifier deliberately does not guess tensor metadata from opaque model files.
pub fn compare_tensor_inventory(
    claimed: &[TensorEntry],
    observed: &[TensorEntry],
) -> Vec<Diagnostic> {
    let canon = |xs: &[TensorEntry]| -> BTreeMap<String, (String, Vec<u64>, String)> {
        xs.iter()
            .map(|t| {
                (
                    t.name.clone(),
                    (t.dtype.clone(), t.shape.clone(), t.file.clone()),
                )
            })
            .collect()
    };
    let a = canon(claimed);
    let b = canon(observed);
    let mut out = Vec::new();
    for (name, claim) in &a {
        match b.get(name) {
            None => out.push(Diagnostic::MetadataInconsistent {
                detail: format!("tensor {} missing from observed metadata", name),
            }),
            Some(actual) if claim != actual => out.push(Diagnostic::MetadataInconsistent {
                detail: format!("tensor {} metadata differs", name),
            }),
            _ => {}
        }
    }
    for name in b.keys() {
        if !a.contains_key(name) {
            out.push(Diagnostic::MetadataInconsistent {
                detail: format!("unexpected tensor {} in observed metadata", name),
            });
        }
    }
    out.sort_by(|x, y| diagnostic_key(x).cmp(&diagnostic_key(y)));
    out
}
