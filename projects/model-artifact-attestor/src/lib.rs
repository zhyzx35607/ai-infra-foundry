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
const CHUNK: usize = 64 * 1024;
const MAX_PATH: usize = 4096;
const MAX_FILES: usize = 100_000;
const MAX_BYTES: u64 = 1 << 40;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub schema_version: u32,
    pub files: Vec<FileEntry>,
    #[serde(default)]
    pub tensors: Vec<Tensor>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub algorithm: String,
    pub digest: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tensor {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub file: String,
}
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Discrepancy {
    Missing {
        path: String,
    },
    Unexpected {
        path: String,
    },
    SizeMismatch {
        path: String,
        expected: u64,
        actual: u64,
    },
    DigestMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    UnsafePath {
        path: String,
    },
    IoError {
        path: String,
        message: String,
    },
    LimitExceeded {
        path: String,
    },
}
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub valid: bool,
    pub content_root: String,
    pub discrepancies: Vec<Discrepancy>,
}
#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid manifest: {0}")]
    Invalid(String),
    #[error("I/O: {0}")]
    Io(#[from] io::Error),
}
fn safe_path(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_PATH || s.contains('\\') || s.contains('\0') {
        return false;
    }
    let p = Path::new(s);
    let mut n = 0;
    for c in p.components() {
        if !matches!(c, Component::Normal(_)) {
            return false;
        }
        n += 1;
    }
    n > 0
}
fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn canonical_parts(m: &Manifest) -> (Vec<FileEntry>, Vec<Tensor>) {
    let mut f = m.files.clone();
    f.sort_by(|a, b| a.path.cmp(&b.path));
    let mut t = m.tensors.clone();
    t.sort();
    (f, t)
}
pub fn validate(m: &Manifest) -> Result<(), Error> {
    if m.schema_version != SCHEMA_VERSION {
        return Err(Error::Invalid(format!(
            "unsupported schema_version {}",
            m.schema_version
        )));
    }
    if m.files.len() > MAX_FILES {
        return Err(Error::Invalid("too many files".into()));
    }
    let mut paths = BTreeSet::new();
    for f in &m.files {
        if !safe_path(&f.path) {
            return Err(Error::Invalid(format!("unsafe path: {}", f.path)));
        }
        if !paths.insert(f.path.as_str()) {
            return Err(Error::Invalid(format!("duplicate path: {}", f.path)));
        }
        if f.algorithm != "sha256" || !valid_digest(&f.digest) {
            return Err(Error::Invalid(format!(
                "unsupported algorithm or invalid digest for {}",
                f.path
            )));
        }
    }
    let mut names = BTreeSet::new();
    for t in &m.tensors {
        if t.name.is_empty()
            || t.dtype.is_empty()
            || !paths.contains(t.file.as_str())
            || !names.insert(t.name.as_str())
        {
            return Err(Error::Invalid(format!(
                "invalid tensor metadata: {}",
                t.name
            )));
        }
    }
    Ok(())
}
pub fn content_root(m: &Manifest) -> Result<String, Error> {
    validate(m)?;
    let (files, tensors) = canonical_parts(m);
    let bytes = serde_json::to_vec(&Manifest {
        schema_version: m.schema_version,
        files,
        tensors,
    })
    .expect("serializable manifest");
    Ok(format!("sha256:{}", hex::encode(Sha256::digest(bytes))))
}
pub fn canonical_json(m: &Manifest) -> Result<Vec<u8>, Error> {
    validate(m)?;
    let (files, tensors) = canonical_parts(m);
    Ok(serde_json::to_vec_pretty(&Manifest {
        schema_version: m.schema_version,
        files,
        tensors,
    })
    .expect("serializable manifest"))
}
pub fn parse_manifest(s: &str) -> Result<Manifest, Error> {
    let m: Manifest = serde_json::from_str(s).map_err(|e| Error::Invalid(e.to_string()))?;
    validate(&m)?;
    Ok(m)
}
fn hash(path: &Path) -> io::Result<(u64, String)> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0; CHUNK];
    let mut n = 0u64;
    loop {
        let r = f.read(&mut buf)?;
        if r == 0 {
            break;
        }
        n = n
            .checked_add(r as u64)
            .ok_or_else(|| io::Error::other("size overflow"))?;
        if n > MAX_BYTES {
            return Err(io::Error::other("size limit exceeded"));
        }
        h.update(&buf[..r]);
    }
    Ok((n, hex::encode(h.finalize())))
}
fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) -> io::Result<()> {
    for ent in fs::read_dir(dir)? {
        let ent = ent?;
        let p = ent.path();
        let md = fs::symlink_metadata(&p)?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            walk(root, &p, out)?
        } else if md.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                if let Some(s) = rel.to_str() {
                    let s = s.replace(std::path::MAIN_SEPARATOR, "/");
                    if safe_path(&s) {
                        out.insert(s, p);
                    }
                }
            }
        }
    }
    Ok(())
}
pub fn verify(root: &Path, m: &Manifest) -> Result<Report, Error> {
    validate(m)?;
    let root_meta = fs::symlink_metadata(root)?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err(Error::Invalid("root must be a real directory".into()));
    }
    let mut found = BTreeMap::new();
    walk(root, root, &mut found)?;
    let mut ds = Vec::new();
    let expected: BTreeSet<_> = m.files.iter().map(|f| f.path.as_str()).collect();
    for f in &m.files {
        let path = root.join(&f.path);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => ds.push(Discrepancy::Missing {
                path: f.path.clone(),
            }),
            Err(e) => ds.push(Discrepancy::IoError {
                path: f.path.clone(),
                message: e.to_string(),
            }),
            Ok(md) if md.file_type().is_symlink() || !md.is_file() => {
                ds.push(Discrepancy::UnsafePath {
                    path: f.path.clone(),
                })
            }
            Ok(_) => match hash(&path) {
                Err(e) if e.to_string().contains("limit") => ds.push(Discrepancy::LimitExceeded {
                    path: f.path.clone(),
                }),
                Err(e) => ds.push(Discrepancy::IoError {
                    path: f.path.clone(),
                    message: e.to_string(),
                }),
                Ok((size, digest)) => {
                    if size != f.size {
                        ds.push(Discrepancy::SizeMismatch {
                            path: f.path.clone(),
                            expected: f.size,
                            actual: size,
                        })
                    }
                    if digest != f.digest {
                        ds.push(Discrepancy::DigestMismatch {
                            path: f.path.clone(),
                            expected: f.digest.clone(),
                            actual: digest,
                        })
                    }
                }
            },
        }
    }
    for p in found.keys() {
        if !expected.contains(p.as_str()) {
            ds.push(Discrepancy::Unexpected { path: p.clone() })
        }
    }
    ds.sort_by_key(|d| serde_json::to_string(d).unwrap_or_default());
    Ok(Report {
        valid: ds.is_empty(),
        content_root: content_root(m)?,
        discrepancies: ds,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    fn entry(path: &str, bytes: &[u8]) -> FileEntry {
        FileEntry {
            path: path.into(),
            size: bytes.len() as u64,
            algorithm: "sha256".into(),
            digest: hex::encode(Sha256::digest(bytes)),
        }
    }
    #[test]
    fn canonical_root_and_reordered_manifest() {
        let a = Manifest {
            schema_version: 1,
            files: vec![entry("b", b"b"), entry("a", b"a")],
            tensors: vec![],
        };
        let mut b = a.clone();
        b.files.reverse();
        assert_eq!(content_root(&a).unwrap(), content_root(&b).unwrap());
    }
    #[test]
    fn classifications_for_changed_missing_oversized_and_escaping() {
        let d = tempdir().unwrap();
        fs::write(d.path().join("changed"), b"new").unwrap();
        fs::write(d.path().join("large"), b"12345").unwrap();
        let m = Manifest {
            schema_version: 1,
            files: vec![
                entry("changed", b"old"),
                entry("missing", b"x"),
                entry("large", b"12"),
                entry("../escape", b"x"),
            ],
            tensors: vec![],
        };
        assert!(validate(&m).is_err());
        let safe = Manifest {
            schema_version: 1,
            files: m.files[..3].to_vec(),
            tensors: vec![],
        };
        let r = verify(d.path(), &safe).unwrap();
        assert!(r
            .discrepancies
            .iter()
            .any(|x| matches!(x,Discrepancy::DigestMismatch{path,..} if path=="changed")));
        assert!(r
            .discrepancies
            .iter()
            .any(|x| matches!(x,Discrepancy::Missing{path} if path=="missing")));
        assert!(r
            .discrepancies
            .iter()
            .any(|x| matches!(x,Discrepancy::SizeMismatch{path,..} if path=="large")));
    }
}
