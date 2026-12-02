use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path},
};

pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    pub files: Vec<FileEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymlinkPolicy {
    Reject,
    Ignore,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub chunk_size: usize,
    pub max_file_size: u64,
    pub max_entries: usize,
    pub symlinks: SymlinkPolicy,
    /// Relative glob patterns; `*` and `?` do not cross `/`, `**` does.
    pub exclusions: Vec<String>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            chunk_size: 1024 * 1024,
            max_file_size: u64::MAX,
            max_entries: 1_000_000,
            symlinks: SymlinkPolicy::Reject,
            exclusions: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Finding {
    Missing {
        path: String,
    },
    Unexpected {
        path: String,
    },
    Modified {
        path: String,
        expected_sha256: String,
        actual_sha256: String,
    },
    MetadataMismatch {
        path: String,
        expected_size: u64,
        actual_size: u64,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Verification {
    pub valid: bool,
    pub findings: Vec<Finding>,
}

pub fn normalize_path(path: &Path) -> Result<String, String> {
    let mut out = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(v) => out.push(v.to_str().ok_or("path is not UTF-8")?),
            Component::CurDir => {}
            _ => return Err("path must be relative and contain no parent components".into()),
        }
    }
    if out.is_empty() {
        return Err("path is empty".into());
    }
    Ok(out.join("/"))
}

pub fn hash_reader<R: Read>(
    reader: &mut R,
    chunk_size: usize,
    max_size: u64,
) -> io::Result<(u64, String)> {
    if chunk_size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "chunk size must be positive",
        ));
    }
    let mut buf = vec![0; chunk_size];
    let mut hash = Sha256::new();
    let mut size = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size = size
            .checked_add(n as u64)
            .ok_or_else(|| io::Error::other("file size overflow"))?;
        if size > max_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("file exceeds size limit of {max_size} bytes"),
            ));
        }
        hash.update(&buf[..n]);
    }
    Ok((size, hex::encode(hash.finalize())))
}
pub fn hash_file(path: &Path, options: &Options) -> io::Result<(u64, String)> {
    hash_reader(
        &mut File::open(path)?,
        options.chunk_size,
        options.max_file_size,
    )
}

pub fn create_manifest(root: &Path, options: &Options) -> io::Result<Manifest> {
    if options.chunk_size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "chunk size must be positive",
        ));
    }
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "root must be a directory",
        ));
    }
    let mut entries = Vec::new();
    collect(root, root, options, &mut entries)?;
    entries.sort_by(|a: &FileEntry, b| a.path.cmp(&b.path));
    Ok(Manifest {
        format_version: FORMAT_VERSION,
        files: entries,
    })
}
fn collect(root: &Path, dir: &Path, opts: &Options, out: &mut Vec<FileEntry>) -> io::Result<()> {
    let mut children = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    children.sort_by_key(|e| e.file_name());
    for child in children {
        let path = child.path();
        let rel = path.strip_prefix(root).map_err(io::Error::other)?;
        let name = normalize_path(rel).map_err(io::Error::other)?;
        if excluded(&name, &opts.exclusions) {
            continue;
        }
        let ty = child.file_type()?;
        if ty.is_symlink() {
            if opts.symlinks == SymlinkPolicy::Reject {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("symlink rejected: {name}"),
                ));
            }
            continue;
        }
        if ty.is_dir() {
            collect(root, &path, opts, out)?;
        } else if ty.is_file() {
            if out.len() >= opts.max_entries {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "entry count limit exceeded",
                ));
            }
            let (size, sha256) = hash_file(&path, opts)?;
            out.push(FileEntry {
                path: name,
                size,
                sha256,
            });
        }
    }
    Ok(())
}
fn excluded(path: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|p| glob_match(p.as_bytes(), path.as_bytes()))
}
fn glob_match(p: &[u8], s: &[u8]) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        if p.is_empty() {
            return s.is_empty();
        }
        if p.starts_with(b"**") {
            let rest = &p[2..];
            return go(rest.strip_prefix(b"/").unwrap_or(rest), s)
                || (!s.is_empty() && go(p, &s[1..]));
        }
        match p[0] {
            b'*' => go(&p[1..], s) || (!s.is_empty() && s[0] != b'/' && go(p, &s[1..])),
            b'?' => !s.is_empty() && s[0] != b'/' && go(&p[1..], &s[1..]),
            c => !s.is_empty() && c == s[0] && go(&p[1..], &s[1..]),
        }
    }
    go(p, s)
}

pub fn canonical_json(manifest: &Manifest) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(manifest)
}
pub fn validate_manifest(m: &Manifest) -> Result<(), String> {
    if m.format_version != FORMAT_VERSION {
        return Err(format!("unsupported format version {}", m.format_version));
    }
    let mut previous: Option<&str> = None;
    for e in &m.files {
        if normalize_path(Path::new(&e.path)).as_deref() != Ok(e.path.as_str()) {
            return Err(format!("invalid or non-canonical path: {}", e.path));
        }
        if previous.is_some_and(|p| p >= e.path.as_str()) {
            return Err(format!("paths must be unique and sorted: {}", e.path));
        }
        if e.sha256.len() != 64
            || !e
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(format!("invalid SHA-256 digest for {}", e.path));
        }
        previous = Some(&e.path);
    }
    Ok(())
}
pub fn parse_manifest(
    bytes: &[u8],
    max_bytes: usize,
    max_entries: usize,
) -> Result<Manifest, String> {
    if bytes.len() > max_bytes {
        return Err("manifest byte limit exceeded".into());
    }
    let m: Manifest =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid manifest: {e}"))?;
    if m.files.len() > max_entries {
        return Err("manifest entry limit exceeded".into());
    }
    validate_manifest(&m)?;
    if canonical_json(&m).map_err(|e| e.to_string())? != bytes {
        return Err("manifest JSON is not canonical".into());
    }
    Ok(m)
}

pub fn verify(root: &Path, manifest: &Manifest, options: &Options) -> io::Result<Verification> {
    validate_manifest(manifest).map_err(io::Error::other)?;
    let actual = create_manifest(root, options)?;
    let expected: BTreeMap<_, _> = manifest
        .files
        .iter()
        .map(|e| (e.path.as_str(), e))
        .collect();
    let observed: BTreeMap<_, _> = actual.files.iter().map(|e| (e.path.as_str(), e)).collect();
    let mut findings = Vec::new();
    for path in expected
        .keys()
        .chain(observed.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        match (expected.get(path), observed.get(path)) {
            (Some(_), None) => findings.push(Finding::Missing { path: path.into() }),
            (None, Some(_)) => findings.push(Finding::Unexpected { path: path.into() }),
            (Some(e), Some(a)) => {
                if e.size != a.size {
                    findings.push(Finding::MetadataMismatch {
                        path: path.into(),
                        expected_size: e.size,
                        actual_size: a.size,
                    });
                }
                if e.sha256 != a.sha256 {
                    findings.push(Finding::Modified {
                        path: path.into(),
                        expected_sha256: e.sha256.clone(),
                        actual_sha256: a.sha256.clone(),
                    });
                }
            }
            _ => unreachable!(),
        }
    }
    Ok(Verification {
        valid: findings.is_empty(),
        findings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streaming_limits_and_globs() {
        let mut input = &b"abcdef"[..];
        let (n, d) = hash_reader(&mut input, 2, 6).unwrap();
        assert_eq!(n, 6);
        assert_eq!(
            d,
            "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721"
        );
        let mut input = &b"abcdef"[..];
        assert!(hash_reader(&mut input, 2, 5).is_err());
        assert!(glob_match(b"**/*.tmp", b"a/b.tmp"));
        assert!(!glob_match(b"*.tmp", b"a/b.tmp"));
    }
    #[test]
    fn deterministic_creation_and_categories() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        fs::create_dir(root.join("d")).unwrap();
        fs::write(root.join("d/a"), b"old").unwrap();
        fs::write(root.join("b"), b"stay").unwrap();
        let opts = Options::default();
        let m = create_manifest(root, &opts).unwrap();
        assert_eq!(
            canonical_json(&m).unwrap(),
            canonical_json(&create_manifest(root, &opts).unwrap()).unwrap()
        );
        fs::write(root.join("d/a"), b"new-long").unwrap();
        fs::remove_file(root.join("b")).unwrap();
        fs::write(root.join("c"), b"x").unwrap();
        let v = verify(root, &m, &opts).unwrap();
        assert!(!v.valid);
        assert!(v
            .findings
            .iter()
            .any(|f| matches!(f,Finding::Modified{path,..} if path=="d/a")));
        assert!(v
            .findings
            .iter()
            .any(|f| matches!(f,Finding::MetadataMismatch{path,..} if path=="d/a")));
        assert!(v
            .findings
            .iter()
            .any(|f| matches!(f,Finding::Missing{path} if path=="b")));
        assert!(v
            .findings
            .iter()
            .any(|f| matches!(f,Finding::Unexpected{path} if path=="c")));
    }
}
