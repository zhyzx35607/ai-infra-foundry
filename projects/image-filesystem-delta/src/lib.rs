use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ScanOptions {
    pub max_entries: usize,
    pub max_depth: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_entries: 1_000_000,
            max_depth: 256,
            max_file_bytes: 1 << 30,
            max_total_bytes: 1 << 40,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileType {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub file_type: FileType,
    pub size: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub digest: Option<String>,
    pub link_target: Option<String>,
    pub hardlink_to: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ScanIssue {
    pub path: String,
    pub kind: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Inventory {
    pub entries: BTreeMap<String, Entry>,
    pub issues: Vec<ScanIssue>,
    pub complete: bool,
    pub bytes_hashed: u64,
}

fn normalized_relative(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub fn inventory(root: impl AsRef<Path>, options: &ScanOptions) -> io::Result<Inventory> {
    let root = root.as_ref();
    let mut result = Inventory {
        entries: BTreeMap::new(),
        issues: Vec::new(),
        complete: true,
        bytes_hashed: 0,
    };
    let mut pending = vec![(PathBuf::new(), 0usize)];
    let mut hardlinks: BTreeMap<(u64, u64), String> = BTreeMap::new();
    while let Some((relative, depth)) = pending.pop() {
        let directory = root.join(&relative);
        let read = match fs::read_dir(&directory) {
            Ok(read) => read,
            Err(error) => {
                let path = if relative.as_os_str().is_empty() {
                    ".".to_owned()
                } else {
                    normalized_relative(&relative)
                };
                result.issues.push(ScanIssue {
                    path,
                    kind: "unreadable_directory".into(),
                    message: error.to_string(),
                });
                result.complete = false;
                continue;
            }
        };
        let mut children = Vec::new();
        for item in read {
            match item {
                Ok(entry) => children.push(entry.path()),
                Err(error) => {
                    result.issues.push(ScanIssue {
                        path: normalized_relative(&relative),
                        kind: "unreadable_entry".into(),
                        message: error.to_string(),
                    });
                    result.complete = false;
                }
            }
        }
        children.sort();
        for full in children {
            if result.entries.len() >= options.max_entries {
                result.issues.push(ScanIssue {
                    path: normalized_relative(&relative),
                    kind: "entry_limit".into(),
                    message: "maximum entry count reached".into(),
                });
                result.complete = false;
                pending.clear();
                break;
            }
            let child_rel = full.strip_prefix(root).unwrap_or(&full).to_path_buf();
            let path = normalized_relative(&child_rel);
            let metadata = match fs::symlink_metadata(&full) {
                Ok(metadata) => metadata,
                Err(error) => {
                    result.issues.push(ScanIssue {
                        path,
                        kind: "unreadable_metadata".into(),
                        message: error.to_string(),
                    });
                    result.complete = false;
                    continue;
                }
            };
            let kind = metadata.file_type();
            let file_type = if kind.is_file() {
                FileType::File
            } else if kind.is_dir() {
                FileType::Directory
            } else if kind.is_symlink() {
                FileType::Symlink
            } else {
                FileType::Other
            };
            let size = metadata.size();
            let mut digest = None;
            let mut link_target = None;
            let mut hardlink_to = None;
            if file_type == FileType::Symlink {
                link_target = fs::read_link(&full)
                    .ok()
                    .map(|target| target.to_string_lossy().into_owned());
            }
            if file_type == FileType::File {
                let identity = (metadata.dev(), metadata.ino());
                if metadata.nlink() > 1 {
                    if let Some(first) = hardlinks.get(&identity) {
                        hardlink_to = Some(first.clone());
                    } else {
                        hardlinks.insert(identity, path.clone());
                    }
                }
                if hardlink_to.is_none() {
                    if size > options.max_file_bytes
                        || result.bytes_hashed.saturating_add(size) > options.max_total_bytes
                    {
                        result.issues.push(ScanIssue {
                            path: path.clone(),
                            kind: "content_limit".into(),
                            message: "file or total hashing byte limit exceeded".into(),
                        });
                        result.complete = false;
                    } else {
                        match hash_file(&full, size) {
                            Ok(hash) => {
                                digest = Some(hash);
                                result.bytes_hashed += size;
                            }
                            Err(error) => {
                                result.issues.push(ScanIssue {
                                    path: path.clone(),
                                    kind: "unreadable_content".into(),
                                    message: error.to_string(),
                                });
                                result.complete = false;
                            }
                        }
                    }
                }
            }
            result.entries.insert(
                path.clone(),
                Entry {
                    path,
                    file_type,
                    size,
                    mode: metadata.permissions().mode() & 0o7777,
                    uid: metadata.uid(),
                    gid: metadata.gid(),
                    digest,
                    link_target,
                    hardlink_to,
                },
            );
            if file_type == FileType::Directory {
                if depth >= options.max_depth {
                    result.issues.push(ScanIssue {
                        path: normalized_relative(&child_rel),
                        kind: "depth_limit".into(),
                        message: "maximum traversal depth reached".into(),
                    });
                    result.complete = false;
                } else {
                    pending.push((child_rel, depth + 1));
                }
            }
        }
    }
    result
        .issues
        .sort_by(|a, b| (&a.path, &a.kind, &a.message).cmp(&(&b.path, &b.kind, &b.message)));
    Ok(result)
}

fn hash_file(path: &Path, expected: u64) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut read_total = 0u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        read_total += count as u64;
        hasher.update(&buffer[..count]);
    }
    if read_total != expected {
        return Err(io::Error::other("file size changed during scan"));
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
    MetadataOnly,
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub path: String,
    pub kind: ChangeKind,
    pub before: Option<Entry>,
    pub after: Option<Entry>,
    pub size_delta: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Delta {
    pub changes: Vec<Change>,
    pub added_bytes: u64,
    pub removed_bytes: u64,
    pub net_bytes: i64,
}

pub fn compare(before: &Inventory, after: &Inventory) -> Delta {
    let paths: std::collections::BTreeSet<_> = before
        .entries
        .keys()
        .chain(after.entries.keys())
        .cloned()
        .collect();
    let mut changes = Vec::new();
    let mut added_bytes = 0u64;
    let mut removed_bytes = 0u64;
    for path in paths {
        let old = before.entries.get(&path);
        let new = after.entries.get(&path);
        let kind = match (old, new) {
            (None, Some(_)) => ChangeKind::Added,
            (Some(_), None) => ChangeKind::Removed,
            (Some(a), Some(b))
                if a.digest != b.digest || a.file_type != b.file_type || a.size != b.size =>
            {
                ChangeKind::Modified
            }
            (Some(a), Some(b)) if a != b => ChangeKind::MetadataOnly,
            _ => continue,
        };
        let old_size = old.map_or(0, |e| e.size);
        let new_size = new.map_or(0, |e| e.size);
        if kind == ChangeKind::Added {
            added_bytes += new_size;
        }
        if kind == ChangeKind::Removed {
            removed_bytes += old_size;
        }
        changes.push(Change {
            path,
            kind,
            before: old.cloned(),
            after: new.cloned(),
            size_delta: new_size as i64 - old_size as i64,
        });
    }
    let net_bytes = added_bytes as i64 - removed_bytes as i64;
    Delta {
        changes,
        added_bytes,
        removed_bytes,
        net_bytes,
    }
}

pub fn ranked_changes(delta: &Delta) -> Vec<&Change> {
    let mut changes: Vec<_> = delta.changes.iter().collect();
    changes.sort_by(|a, b| {
        b.size_delta
            .unsigned_abs()
            .cmp(&a.size_delta.unsigned_abs())
            .then_with(|| a.path.cmp(&b.path))
    });
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_content_metadata_links_and_bounds() {
        let base = std::env::temp_dir().join(format!("image-delta-test-{}", std::process::id()));
        let left = base.join("left");
        let right = base.join("right");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(left.join("content"), b"old").unwrap();
        fs::write(right.join("content"), b"new-data").unwrap();
        fs::write(left.join("mode"), b"same").unwrap();
        fs::write(right.join("mode"), b"same").unwrap();
        fs::set_permissions(right.join("mode"), fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink("content", right.join("link")).unwrap();
        let options = ScanOptions {
            max_file_bytes: 5,
            ..ScanOptions::default()
        };
        let a = inventory(&left, &options).unwrap();
        let b = inventory(&right, &options).unwrap();
        let delta = compare(&a, &b);
        assert!(delta
            .changes
            .iter()
            .any(|c| c.path == "content" && c.kind == ChangeKind::Modified));
        assert!(delta
            .changes
            .iter()
            .any(|c| c.path == "mode" && c.kind == ChangeKind::MetadataOnly));
        assert!(delta
            .changes
            .iter()
            .any(|c| c.path == "link" && c.kind == ChangeKind::Added));
        assert!(b.issues.iter().any(|issue| issue.kind == "content_limit"));
        assert_eq!(
            inventory(&right, &options)
                .unwrap()
                .entries
                .keys()
                .collect::<Vec<_>>(),
            b.entries.keys().collect::<Vec<_>>()
        );
        fs::remove_dir_all(base).unwrap();
    }
}
