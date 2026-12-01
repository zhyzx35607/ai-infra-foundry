use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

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
    if !root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "snapshot root must be a directory",
        ));
    }
    let root = root.to_path_buf();
    let mut entries = Vec::new();
    let mut stack = vec![(root.clone(), PathBuf::new())];
    let mut visited = BTreeSet::new();
    while let Some((dir, relative_dir)) = stack.pop() {
        let canonical_dir = fs::canonicalize(&dir)?;
        if !visited.insert((canonical_dir.clone(), relative_dir.clone())) {
            continue;
        }
        let mut children = fs::read_dir(&dir)?.collect::<Result<Vec<_>, _>>()?;
        children.sort_by_key(|entry| entry.file_name());
        for item in children {
            let path = item.path();
            let relative = relative_dir.join(item.file_name());
            let rel = relative.to_string_lossy().replace('\\', "/");
            if ignored(&rel, ignores) {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.file_type().is_symlink() {
                if symlinks == SymlinkMode::Skip {
                    continue;
                }
                let target = fs::read_link(&path)?.to_string_lossy().into_owned();
                if symlinks == SymlinkMode::Follow {
                    let followed = fs::metadata(&path)?;
                    if followed.is_dir() {
                        let target = fs::canonicalize(&path)?;
                        if target.starts_with(&root) {
                            stack.push((path, relative));
                        }
                    } else if followed.is_file() {
                        entries.push(file_entry(&path, rel, &followed, Some(target))?);
                    }
                } else {
                    entries.push(Entry {
                        path: rel,
                        kind: "symlink".into(),
                        size: target.len() as u64,
                        modified_ns: mtime(&metadata),
                        mode: mode(&metadata),
                        sha256: digest(target.as_bytes()),
                        target: Some(target),
                    });
                }
            } else if metadata.is_dir() {
                let target = fs::canonicalize(&path)?;
                if target.starts_with(&root) {
                    stack.push((path, relative));
                }
            } else if metadata.is_file() {
                entries.push(file_entry(&path, rel, &metadata, None)?);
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

fn file_entry(
    path: &Path,
    rel: String,
    metadata: &fs::Metadata,
    target: Option<String>,
) -> io::Result<Entry> {
    let mut file = File::open(path)?;
    Ok(Entry {
        path: rel,
        kind: "file".into(),
        size: metadata.len(),
        modified_ns: mtime(metadata),
        mode: mode(metadata),
        sha256: hash_reader(&mut file)?,
        target,
    })
}

pub fn diff(old: &Manifest, new: &Manifest) -> Vec<Change> {
    let a: BTreeMap<_, _> = old.entries.iter().map(|e| (&e.path, e)).collect();
    let b: BTreeMap<_, _> = new.entries.iter().map(|e| (&e.path, e)).collect();
    let paths: BTreeSet<_> = a.keys().chain(b.keys()).copied().collect();
    paths
        .into_iter()
        .filter_map(|p| match (a.get(p), b.get(p)) {
            (None, Some(n)) => Some(change(p, "added", None, Some(n))),
            (Some(o), None) => Some(change(p, "removed", Some(o), None)),
            (Some(o), Some(n)) if o.sha256 != n.sha256 || o.kind != n.kind => {
                Some(change(p, "content_changed", Some(o), Some(n)))
            }
            (Some(o), Some(n))
                if o.size != n.size
                    || o.modified_ns != n.modified_ns
                    || o.mode != n.mode
                    || o.target != n.target =>
            {
                Some(change(p, "metadata_changed", Some(o), Some(n)))
            }
            _ => None,
        })
        .collect()
}

fn change(path: &str, kind: &str, before: Option<&&Entry>, after: Option<&&Entry>) -> Change {
    Change {
        path: path.to_owned(),
        kind: kind.into(),
        before: before.map(|e| (*e).clone()),
        after: after.map(|e| (*e).clone()),
    }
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
    let root_matches = actual.root == expected.root;
    Ok(Verification {
        valid: changes.is_empty() && root_matches,
        root_matches,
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
    let mut sorted = entries.iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut level: Vec<Vec<u8>> = sorted
        .iter()
        .map(|entry| {
            let mut h = Sha256::new();
            h.update(b"leaf\0");
            // Content identity deliberately excludes filesystem timestamps and permissions.
            h.update(entry.path.as_bytes());
            h.update([0]);
            h.update(entry.kind.as_bytes());
            h.update([0]);
            h.update(entry.sha256.as_bytes());
            h.update([0]);
            h.update(entry.size.to_le_bytes());
            if let Some(target) = &entry.target {
                h.update(target.as_bytes());
            }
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
    rules.iter().any(|rule| {
        if let Some(suffix) = rule.strip_prefix("*") {
            path.ends_with(suffix)
        } else if let Some(prefix) = rule.strip_suffix("/**") {
            path == prefix || path.starts_with(&format!("{prefix}/"))
        } else if let Some(prefix) = rule.strip_suffix('/') {
            path == prefix || path.starts_with(&format!("{prefix}/"))
        } else {
            path == rule || path.starts_with(&format!("{rule}/"))
        }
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
