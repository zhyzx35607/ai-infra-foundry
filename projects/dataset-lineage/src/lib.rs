use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymlinkMode {
    Skip,
    Record,
    Follow,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub kind: String,
    pub size: u64,
    pub modified_ns: Option<u128>,
    pub mode: Option<u32>,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub version: u32,
    pub root: String,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub kind: String,
    pub before: Option<Entry>,
    pub after: Option<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Verification {
    pub valid: bool,
    pub root_matches: bool,
    pub missing: Vec<String>,
    pub modified: Vec<String>,
    pub unexpected: Vec<String>,
}

pub fn snapshot(root: &Path, ignores: &[String], symlinks: SymlinkMode) -> io::Result<Manifest> {
    let mut entries = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut visited = BTreeSet::new();
    while let Some(dir) = stack.pop() {
        let canonical_dir = fs::canonicalize(&dir)?;
        if !visited.insert(canonical_dir) {
            continue;
        }
        let mut children = fs::read_dir(&dir)?.collect::<Result<Vec<_>, _>>()?;
        children.sort_by_key(|e| e.file_name());
        for item in children {
            let path = item.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if ignored(&rel, ignores) {
                continue;
            }
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                if symlinks == SymlinkMode::Skip {
                    continue;
                }
                let target = fs::read_link(&path)?.to_string_lossy().into_owned();
                if symlinks == SymlinkMode::Follow {
                    if path.is_dir() {
                        stack.push(path.clone());
                    } else if path.is_file() {
                        let mut file = File::open(&path)?;
                        let hash = hash_reader(&mut file)?;
                        entries.push(Entry {
                            path: rel,
                            kind: "file".into(),
                            size: fs::metadata(&path)?.len(),
                            modified_ns: mtime(&meta),
                            mode: mode(&meta),
                            sha256: hash,
                            target: Some(target),
                        });
                    }
                    continue;
                }
                let bytes = target.as_bytes();
                entries.push(Entry {
                    path: rel,
                    kind: "symlink".into(),
                    size: bytes.len() as u64,
                    modified_ns: mtime(&meta),
                    mode: mode(&meta),
                    sha256: digest(bytes),
                    target: Some(target),
                });
            } else if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let mut file = File::open(&path)?;
                let hash = hash_reader(&mut file)?;
                entries.push(Entry {
                    path: rel,
                    kind: "file".into(),
                    size: meta.len(),
                    modified_ns: mtime(&meta),
                    mode: mode(&meta),
                    sha256: hash,
                    target: None,
                });
            }
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let root_hash = merkle(&entries)?;
    Ok(Manifest {
        version: 1,
        root: root_hash,
        entries,
    })
}

pub fn diff(old: &Manifest, new: &Manifest) -> Vec<Change> {
    let a: BTreeMap<_, _> = old.entries.iter().map(|e| (&e.path, e)).collect();
    let b: BTreeMap<_, _> = new.entries.iter().map(|e| (&e.path, e)).collect();
    let paths: BTreeSet<_> = a.keys().chain(b.keys()).copied().collect();
    paths
        .into_iter()
        .filter_map(|p| match (a.get(p), b.get(p)) {
            (None, Some(n)) => Some(Change {
                path: p.clone(),
                kind: "added".into(),
                before: None,
                after: Some((*n).clone()),
            }),
            (Some(o), None) => Some(Change {
                path: p.clone(),
                kind: "removed".into(),
                before: Some((*o).clone()),
                after: None,
            }),
            (Some(o), Some(n)) if o.sha256 != n.sha256 || o.kind != n.kind => Some(Change {
                path: p.clone(),
                kind: "content_changed".into(),
                before: Some((*o).clone()),
                after: Some((*n).clone()),
            }),
            (Some(o), Some(n))
                if o.size != n.size
                    || o.modified_ns != n.modified_ns
                    || o.mode != n.mode
                    || o.target != n.target =>
            {
                Some(Change {
                    path: p.clone(),
                    kind: "metadata_changed".into(),
                    before: Some((*o).clone()),
                    after: Some((*n).clone()),
                })
            }
            _ => None,
        })
        .collect()
}

pub fn verify(
    root: &Path,
    expected: &Manifest,
    ignores: &[String],
    symlinks: SymlinkMode,
) -> io::Result<Verification> {
    let actual = snapshot(root, ignores, symlinks)?;
    let changes = diff(expected, &actual);
    let missing = changes
        .iter()
        .filter(|c| c.kind == "removed")
        .map(|c| c.path.clone())
        .collect();
    let unexpected = changes
        .iter()
        .filter(|c| c.kind == "added")
        .map(|c| c.path.clone())
        .collect();
    let modified = changes
        .iter()
        .filter(|c| c.kind == "content_changed" || c.kind == "metadata_changed")
        .map(|c| c.path.clone())
        .collect();
    Ok(Verification {
        valid: changes.is_empty() && actual.root == expected.root,
        root_matches: actual.root == expected.root,
        missing,
        modified,
        unexpected,
    })
}

pub fn write_manifest(path: &Path, manifest: &Manifest) -> io::Result<()> {
    fs::write(
        path,
        serde_json::to_vec_pretty(manifest).map_err(io::Error::other)?,
    )
}
pub fn read_manifest(path: &Path) -> io::Result<Manifest> {
    serde_json::from_slice(&fs::read(path)?).map_err(io::Error::other)
}

pub fn merkle(entries: &[Entry]) -> io::Result<String> {
    let mut level: Vec<Vec<u8>> = entries
        .iter()
        .map(|e| {
            let mut h = Sha256::new();
            h.update(b"leaf\0");
            h.update(serde_json::to_vec(e).unwrap_or_default());
            h.finalize().to_vec()
        })
        .collect();
    if level.is_empty() {
        return Ok(digest(b"dataset-lineage-empty-v1"));
    }
    while level.len() > 1 {
        let mut next = Vec::new();
        for pair in level.chunks(2) {
            let right = pair.get(1).unwrap_or(&pair[0]);
            let mut h = Sha256::new();
            h.update(b"node\0");
            h.update(&pair[0]);
            h.update(right);
            next.push(h.finalize().to_vec());
        }
        level = next;
    }
    Ok(hex::encode(&level[0]))
}

fn hash_reader(reader: &mut impl Read) -> io::Result<String> {
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}
fn digest(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
fn ignored(path: &str, rules: &[String]) -> bool {
    rules.iter().any(|r| {
        path == r
            || path.starts_with(&format!("{}/", r))
            || (r.starts_with("*") && path.ends_with(&r[1..]))
    })
}
fn mtime(meta: &fs::Metadata) -> Option<u128> {
    meta.modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}
#[cfg(unix)]
fn mode(meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode())
}
#[cfg(not(unix))]
fn mode(_: &fs::Metadata) -> Option<u32> {
    None
}
