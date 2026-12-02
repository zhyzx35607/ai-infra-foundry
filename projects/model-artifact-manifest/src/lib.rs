use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

const FORMAT_VERSION: u32 = 1;
const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub format_version: u32,
    pub content_id: String,
    pub metadata: BTreeMap<String, serde_json::Value>,
    pub files: Vec<FileEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Diagnostic {
    Missing {
        path: String,
    },
    Unexpected {
        path: String,
    },
    DigestMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    SizeMismatch {
        path: String,
        expected: u64,
        actual: u64,
    },
    Unreadable {
        path: String,
        message: String,
    },
    InvalidPath {
        path: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Verification {
    pub format_version: u32,
    pub content_id: String,
    pub valid: bool,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RegistryPayload {
    format_version: u32,
    manifests: BTreeMap<String, Manifest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RegistryFile {
    checksum: String,
    payload: RegistryPayload,
}

#[derive(Clone, Debug, Default)]
pub struct Registry {
    manifests: BTreeMap<String, Manifest>,
}

pub fn normalize_path(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let part = value
                    .to_str()
                    .ok_or_else(|| "path is not valid UTF-8".to_string())?;
                if part.is_empty() {
                    return Err("empty path component".into());
                }
                parts.push(part);
            }
            Component::CurDir => {}
            _ => return Err("path must be relative and cannot contain parent components".into()),
        }
    }
    if parts.is_empty() {
        return Err("path must name a file".into());
    }
    Ok(parts.join("/"))
}

pub fn create_manifest(
    root: &Path,
    metadata: BTreeMap<String, serde_json::Value>,
) -> io::Result<Manifest> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut manifest = Manifest {
        format_version: FORMAT_VERSION,
        content_id: String::new(),
        metadata,
        files,
    };
    manifest.content_id = content_id(&manifest)?;
    Ok(manifest)
}

fn collect_files(root: &Path, directory: &Path, files: &mut Vec<FileEntry>) -> io::Result<()> {
    for item in fs::read_dir(directory)? {
        let item = item?;
        let path = item.path();
        let kind = item.file_type()?;
        if kind.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("symlink is not allowed: {}", path.display()),
            ));
        }
        if kind.is_dir() {
            collect_files(root, &path, files)?;
        } else if kind.is_file() {
            let relative = path.strip_prefix(root).map_err(io::Error::other)?;
            let normalized = normalize_path(relative).map_err(io::Error::other)?;
            let (size, digest) = hash_file(&path)?;
            files.push(FileEntry {
                path: normalized,
                size,
                sha256: digest,
            });
        }
    }
    Ok(())
}

fn hash_file(path: &Path) -> io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut buffer = [0_u8; CHUNK_SIZE];
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size = size
            .checked_add(count as u64)
            .ok_or_else(|| io::Error::other("file size overflow"))?;
        hash.update(&buffer[..count]);
    }
    Ok((size, hex::encode(hash.finalize())))
}

fn content_id(manifest: &Manifest) -> serde_json::Result<String> {
    #[derive(Serialize)]
    struct Identity<'a> {
        format_version: u32,
        metadata: &'a BTreeMap<String, serde_json::Value>,
        files: &'a [FileEntry],
    }
    let canonical = serde_json::to_vec(&Identity {
        format_version: manifest.format_version,
        metadata: &manifest.metadata,
        files: &manifest.files,
    })?;
    Ok(hex::encode(Sha256::digest(canonical)))
}

pub fn validate_manifest(manifest: &Manifest) -> Result<(), String> {
    if manifest.format_version != FORMAT_VERSION {
        return Err(format!(
            "unsupported format version {}",
            manifest.format_version
        ));
    }
    let mut previous: Option<&str> = None;
    for file in &manifest.files {
        let normalized = normalize_path(Path::new(&file.path))
            .map_err(|_| format!("invalid path: {}", file.path))?;
        if normalized != file.path {
            return Err(format!("non-normalized path: {}", file.path));
        }
        if previous.is_some_and(|p| p >= file.path.as_str()) {
            return Err(format!(
                "file paths must be unique and sorted: {}",
                file.path
            ));
        }
        if file.sha256.len() != 64
            || !file
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(format!("invalid SHA-256 digest for {}", file.path));
        }
        previous = Some(&file.path);
    }
    if content_id(manifest).map_err(|e| e.to_string())? != manifest.content_id {
        return Err("content ID does not match manifest contents".into());
    }
    Ok(())
}

pub fn verify_inventory(root: &Path, manifest: &Manifest) -> Verification {
    let mut diagnostics = Vec::new();
    let expected: BTreeMap<&str, &FileEntry> = manifest
        .files
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    let mut observed = BTreeSet::new();
    match collect_inventory_paths(root, root, &mut observed, &mut diagnostics) {
        Ok(()) => {}
        Err(error) => diagnostics.push(Diagnostic::Unreadable {
            path: ".".into(),
            message: error.to_string(),
        }),
    }
    for path in observed.difference(&expected.keys().map(|key| (*key).to_string()).collect()) {
        diagnostics.push(Diagnostic::Unexpected { path: path.clone() });
    }
    for (path, entry) in &expected {
        let full_path = root.join(path);
        if !observed.contains(*path) {
            diagnostics.push(Diagnostic::Missing {
                path: (*path).to_string(),
            });
            continue;
        }
        match hash_file(&full_path) {
            Ok((size, actual)) => {
                if size != entry.size {
                    diagnostics.push(Diagnostic::SizeMismatch {
                        path: (*path).to_string(),
                        expected: entry.size,
                        actual: size,
                    });
                }
                if actual != entry.sha256 {
                    diagnostics.push(Diagnostic::DigestMismatch {
                        path: (*path).to_string(),
                        expected: entry.sha256.clone(),
                        actual,
                    });
                }
            }
            Err(error) => diagnostics.push(Diagnostic::Unreadable {
                path: (*path).to_string(),
                message: error.to_string(),
            }),
        }
    }
    diagnostics.sort_by(|a, b| {
        diagnostic_path(a)
            .cmp(diagnostic_path(b))
            .then_with(|| diagnostic_kind(a).cmp(&diagnostic_kind(b)))
    });
    Verification {
        format_version: FORMAT_VERSION,
        content_id: manifest.content_id.clone(),
        valid: diagnostics.is_empty(),
        diagnostics,
    }
}

fn collect_inventory_paths(
    root: &Path,
    directory: &Path,
    paths: &mut BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) -> io::Result<()> {
    for item in fs::read_dir(directory)? {
        let item = item?;
        let path = item.path();
        let kind = item.file_type()?;
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let normalized = match normalize_path(relative) {
            Ok(value) => value,
            Err(_) => {
                diagnostics.push(Diagnostic::InvalidPath {
                    path: relative.to_string_lossy().into_owned(),
                });
                continue;
            }
        };
        if kind.is_symlink() {
            diagnostics.push(Diagnostic::InvalidPath { path: normalized });
        } else if kind.is_dir() {
            collect_inventory_paths(root, &path, paths, diagnostics)?;
        } else if kind.is_file() {
            paths.insert(normalized);
        }
    }
    Ok(())
}

fn diagnostic_path(diagnostic: &Diagnostic) -> &str {
    match diagnostic {
        Diagnostic::Missing { path }
        | Diagnostic::Unexpected { path }
        | Diagnostic::DigestMismatch { path, .. }
        | Diagnostic::SizeMismatch { path, .. }
        | Diagnostic::Unreadable { path, .. }
        | Diagnostic::InvalidPath { path } => path,
    }
}
fn diagnostic_kind(diagnostic: &Diagnostic) -> u8 {
    match diagnostic {
        Diagnostic::Missing { .. } => 0,
        Diagnostic::Unexpected { .. } => 1,
        Diagnostic::DigestMismatch { .. } => 2,
        Diagnostic::SizeMismatch { .. } => 3,
        Diagnostic::Unreadable { .. } => 4,
        Diagnostic::InvalidPath { .. } => 5,
    }
}

impl Registry {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let bytes = fs::read(path)?;
        let file: RegistryFile = serde_json::from_slice(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let payload_bytes = serde_json::to_vec(&file.payload).map_err(io::Error::other)?;
        let checksum = hex::encode(Sha256::digest(payload_bytes));
        if checksum != file.checksum {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "registry checksum mismatch",
            ));
        }
        if file.payload.format_version != FORMAT_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported registry version",
            ));
        }
        for (id, manifest) in &file.payload.manifests {
            validate_manifest(manifest)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if id != &manifest.content_id {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "registry key does not match manifest ID",
                ));
            }
        }
        Ok(Self {
            manifests: file.payload.manifests,
        })
    }

    pub fn insert(&mut self, manifest: Manifest) -> Result<bool, String> {
        validate_manifest(&manifest)?;
        match self.manifests.get(&manifest.content_id) {
            Some(existing) if existing == &manifest => Ok(false),
            Some(_) => Err("content ID collision with different manifest".into()),
            None => {
                self.manifests.insert(manifest.content_id.clone(), manifest);
                Ok(true)
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<&Manifest> {
        self.manifests.get(id)
    }
    pub fn manifests(&self) -> &BTreeMap<String, Manifest> {
        &self.manifests
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let payload = RegistryPayload {
            format_version: FORMAT_VERSION,
            manifests: self.manifests.clone(),
        };
        let checksum = hex::encode(Sha256::digest(
            serde_json::to_vec(&payload).map_err(io::Error::other)?,
        ));
        let bytes = serde_json::to_vec_pretty(&RegistryFile { checksum, payload })
            .map_err(io::Error::other)?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let mut temp = temp_path(path);
        let mut attempt = 0_u32;
        let mut file = loop {
            match OpenOptions::new().write(true).create_new(true).open(&temp) {
                Ok(file) => break file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 20 => {
                    attempt += 1;
                    temp = temp_path(path);
                }
                Err(error) => return Err(error),
            }
        };
        let result = (|| {
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temp, path)?;
            File::open(parent)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let nonce = format!(
        "{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    path.with_file_name(format!(
        "{}.{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        nonce
    ))
}
static TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn inventory_identity_and_diagnostics_are_stable() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/a.bin"), b"alpha").unwrap();
        fs::write(dir.path().join("b.bin"), b"beta").unwrap();
        let manifest = create_manifest(dir.path(), BTreeMap::new()).unwrap();
        assert_eq!(
            manifest.content_id,
            create_manifest(dir.path(), BTreeMap::new())
                .unwrap()
                .content_id
        );
        assert!(verify_inventory(dir.path(), &manifest).valid);
        fs::write(dir.path().join("sub/a.bin"), b"changed").unwrap();
        fs::remove_file(dir.path().join("b.bin")).unwrap();
        fs::write(dir.path().join("extra"), b"x").unwrap();
        let result = verify_inventory(dir.path(), &manifest);
        assert_eq!(
            result.diagnostics,
            vec![
                Diagnostic::Missing {
                    path: "b.bin".into()
                },
                Diagnostic::Unexpected {
                    path: "extra".into()
                },
                Diagnostic::DigestMismatch {
                    path: "sub/a.bin".into(),
                    expected: manifest
                        .files
                        .iter()
                        .find(|f| f.path == "sub/a.bin")
                        .unwrap()
                        .sha256
                        .clone(),
                    actual: hex::encode(Sha256::digest(b"changed"))
                },
                Diagnostic::SizeMismatch {
                    path: "sub/a.bin".into(),
                    expected: 5,
                    actual: 7
                },
            ]
        );
        let changed_manifest = create_manifest(dir.path(), BTreeMap::new()).unwrap();
        assert_ne!(manifest.content_id, changed_manifest.content_id);
        assert_eq!(
            changed_manifest.content_id,
            create_manifest(dir.path(), BTreeMap::new())
                .unwrap()
                .content_id
        );
    }

    #[test]
    fn registry_is_immutable_and_detects_corruption() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("model");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("weights"), b"x").unwrap();
        let manifest = create_manifest(&root, BTreeMap::new()).unwrap();
        let registry_path = dir.path().join("registry.json");
        let mut registry = Registry::default();
        assert!(registry.insert(manifest.clone()).unwrap());
        assert!(!registry.insert(manifest.clone()).unwrap());
        registry.save(&registry_path).unwrap();
        assert!(Registry::open(&registry_path)
            .unwrap()
            .get(&manifest.content_id)
            .is_some());
        fs::write(&registry_path, b"{}").unwrap();
        assert_eq!(
            Registry::open(&registry_path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
