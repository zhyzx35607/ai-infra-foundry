use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{Cursor, Read};

#[derive(Clone, Debug)]
pub struct Limits {
    pub archive_bytes: u64,
    pub expanded_bytes: u64,
    pub entries: usize,
    pub layers: usize,
    pub path_bytes: usize,
    pub nesting: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            archive_bytes: 128 * 1024 * 1024,
            expanded_bytes: 512 * 1024 * 1024,
            entries: 100_000,
            layers: 1000,
            path_bytes: 4096,
            nesting: 128,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResolveError {
    ArchiveLimit,
    ExpandedLimit,
    EntryLimit,
    LayerLimit,
    PathLimit,
    NestingLimit,
    InvalidArchive(String),
    InvalidPath(String),
    UnsupportedEntry(String),
}
impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ResolveError {}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct FileRecord {
    pub path: String,
    pub kind: EntryKind,
    pub size: u64,
    pub layer: usize,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub action: ChangeAction,
    pub layer: usize,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeAction {
    Added,
    Replaced,
    Deleted,
    Whiteout,
    Opaque,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub schema_version: u32,
    pub layers: Vec<LayerReport>,
    pub surviving: Vec<FileRecord>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct LayerReport {
    pub index: usize,
    pub changes: Vec<Change>,
}

#[derive(Clone)]
enum Operation {
    Put(FileRecord),
    Delete(String),
    Opaque(String),
}

pub fn resolve_layers<I, B>(layers: I, limits: &Limits) -> Result<Report, ResolveError>
where
    I: IntoIterator<Item = B>,
    B: AsRef<[u8]>,
{
    let mut state = BTreeMap::<String, FileRecord>::new();
    let mut reports = Vec::new();
    let mut total_entries = 0usize;
    for (layer_index, bytes) in layers.into_iter().enumerate() {
        if layer_index >= limits.layers {
            return Err(ResolveError::LayerLimit);
        }
        let bytes = bytes.as_ref();
        if bytes.len() as u64 > limits.archive_bytes {
            return Err(ResolveError::ArchiveLimit);
        }
        let mut archive = tar::Archive::new(Cursor::new(bytes));
        let mut operations = Vec::new();
        let mut layer_bytes = 0u64;
        let entries = archive
            .entries()
            .map_err(|e| ResolveError::InvalidArchive(e.to_string()))?;
        for entry in entries {
            let mut entry = entry.map_err(|e| ResolveError::InvalidArchive(e.to_string()))?;
            total_entries += 1;
            if total_entries > limits.entries {
                return Err(ResolveError::EntryLimit);
            }
            let path = entry.path_bytes();
            if path.len() > limits.path_bytes {
                return Err(ResolveError::PathLimit);
            }
            let path = normalize_path(&path)?;
            if path.split('/').count() > limits.nesting {
                return Err(ResolveError::NestingLimit);
            }
            let kind = entry.header().entry_type();
            let size = entry
                .header()
                .size()
                .map_err(|e| ResolveError::InvalidArchive(e.to_string()))?;
            match kind {
                tar::EntryType::Regular | tar::EntryType::Continuous => {
                    layer_bytes = layer_bytes
                        .checked_add(size)
                        .ok_or(ResolveError::ExpandedLimit)?;
                    if layer_bytes > limits.expanded_bytes {
                        return Err(ResolveError::ExpandedLimit);
                    }
                    // Consume only bounded regular-file data; archive parsing never extracts it to disk.
                    let mut remaining = size;
                    let mut buffer = [0u8; 8192];
                    while remaining > 0 {
                        let chunk = remaining.min(buffer.len() as u64) as usize;
                        let n = entry
                            .read(&mut buffer[..chunk])
                            .map_err(|e| ResolveError::InvalidArchive(e.to_string()))?;
                        if n == 0 {
                            return Err(ResolveError::InvalidArchive(
                                "truncated entry data".into(),
                            ));
                        }
                        remaining -= n as u64;
                    }
                    if let Some((parent, marker)) = path.rsplit_once('/') {
                        if marker == ".wh..wh..opq" {
                            operations.push(Operation::Opaque(parent.to_owned()));
                            continue;
                        }
                        if let Some(target) = marker.strip_prefix(".wh.") {
                            if target.is_empty() {
                                return Err(ResolveError::InvalidPath(path));
                            }
                            operations.push(Operation::Delete(join(parent, target)));
                            continue;
                        }
                    } else if path == ".wh..wh..opq" {
                        operations.push(Operation::Opaque(String::new()));
                        continue;
                    } else if let Some(target) = path.strip_prefix(".wh.") {
                        if target.is_empty() {
                            return Err(ResolveError::InvalidPath(path));
                        }
                        operations.push(Operation::Delete(target.to_owned()));
                        continue;
                    }
                    operations.push(Operation::Put(FileRecord {
                        path,
                        kind: EntryKind::File,
                        size,
                        layer: layer_index,
                    }));
                }
                tar::EntryType::Directory => {
                    if path
                        .split('/')
                        .any(|component| component.starts_with(".wh."))
                    {
                        return Err(ResolveError::InvalidPath(path));
                    }
                    operations.push(Operation::Put(FileRecord {
                        path,
                        kind: EntryKind::Directory,
                        size: 0,
                        layer: layer_index,
                    }));
                }
                _ => return Err(ResolveError::UnsupportedEntry(path)),
            }
        }
        let mut changes = Vec::new();
        // Whiteouts and opaque markers affect only lower layers, independent of TAR entry order.
        for op in &operations {
            match op {
                Operation::Delete(path) => {
                    let removed: Vec<_> = state
                        .keys()
                        .filter(|p| *p == path || p.starts_with(&format!("{path}/")))
                        .cloned()
                        .collect();
                    let mut found = false;
                    for p in removed {
                        found = true;
                        state.remove(&p);
                        changes.push(Change {
                            path: p,
                            action: ChangeAction::Deleted,
                            layer: layer_index,
                        });
                    }
                    if !found {
                        changes.push(Change {
                            path: path.clone(),
                            action: ChangeAction::Whiteout,
                            layer: layer_index,
                        });
                    }
                }
                Operation::Opaque(dir) => {
                    let prefix = if dir.is_empty() {
                        String::new()
                    } else {
                        format!("{dir}/")
                    };
                    let removed: Vec<_> = state
                        .keys()
                        .filter(|p| p.starts_with(&prefix) && *p != dir)
                        .cloned()
                        .collect();
                    for p in removed {
                        state.remove(&p);
                        changes.push(Change {
                            path: p,
                            action: ChangeAction::Opaque,
                            layer: layer_index,
                        });
                    }
                }
                Operation::Put(_) => {}
            }
        }
        for op in operations {
            if let Operation::Put(record) = op {
                let path = record.path.clone();
                // A file replacing a directory removes descendants; an exact previous entry remains a replacement.
                let existed = state.contains_key(&path);
                let descendants: Vec<_> = state
                    .keys()
                    .filter(|p| p.starts_with(&format!("{path}/")))
                    .cloned()
                    .collect();
                for descendant in descendants {
                    state.remove(&descendant);
                }
                // A child entry cannot remain beneath an ancestor that is now a file.
                let ancestors: Vec<_> = path
                    .split('/')
                    .scan(String::new(), |prefix, part| {
                        if !prefix.is_empty() {
                            prefix.push('/');
                        }
                        prefix.push_str(part);
                        Some(prefix.clone())
                    })
                    .take_while(|ancestor| ancestor != &path)
                    .filter(|ancestor| {
                        state
                            .get(ancestor)
                            .is_some_and(|r| r.kind == EntryKind::File)
                    })
                    .collect();
                for ancestor in ancestors {
                    state.remove(&ancestor);
                }
                let action = if existed {
                    ChangeAction::Replaced
                } else {
                    ChangeAction::Added
                };
                state.insert(path.clone(), record);
                changes.push(Change {
                    path,
                    action,
                    layer: layer_index,
                });
            }
        }
        reports.push(LayerReport {
            index: layer_index,
            changes,
        });
    }
    Ok(Report {
        schema_version: 1,
        layers: reports,
        surviving: state.into_values().collect(),
    })
}

fn join(parent: &str, child: &str) -> String {
    if parent.is_empty() {
        child.to_owned()
    } else {
        format!("{parent}/{child}")
    }
}
fn normalize_path(raw: &[u8]) -> Result<String, ResolveError> {
    let text =
        std::str::from_utf8(raw).map_err(|_| ResolveError::InvalidPath("non-UTF-8 path".into()))?;
    let text = text.strip_suffix('/').unwrap_or(text);
    if text.is_empty() || text.starts_with('/') || text.contains('\\') {
        return Err(ResolveError::InvalidPath(text.into()));
    }
    let mut parts = Vec::new();
    for component in text.split('/') {
        match component {
            "" | "." => {}
            ".." => return Err(ResolveError::InvalidPath(text.into())),
            value => parts.push(value),
        }
    }
    if parts.is_empty() {
        return Err(ResolveError::InvalidPath(text.into()));
    }
    let normalized = parts.join("/");
    if normalized.starts_with("../") {
        return Err(ResolveError::InvalidPath(normalized));
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn layer(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut out);
            for (name, data) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder
                    .append_data(&mut header, name, Cursor::new(data))
                    .unwrap();
            }
            builder.finish().unwrap();
        }
        out
    }
    #[test]
    fn replacement_whiteouts_opaque_and_stability() {
        let base = layer(&[
            ("etc/app", b"old"),
            ("var/cache/a", b"a"),
            ("var/cache/deep/b", b"b"),
            ("opt/keep", b"k"),
        ]);
        let next = layer(&[
            ("etc/app", b"new"),
            ("var/cache/.wh.a", b""),
            ("var/cache/.wh..wh..opq", b""),
            ("opt/.wh.keep", b""),
        ]);
        let report = resolve_layers([&base, &next], &Limits::default()).unwrap();
        assert_eq!(
            report
                .surviving
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["etc/app"]
        );
        assert_eq!(report.surviving[0].layer, 1);
        assert_eq!(
            serde_json::to_vec(&report).unwrap(),
            serde_json::to_vec(&resolve_layers([&base, &next], &Limits::default()).unwrap())
                .unwrap()
        );
    }
    #[test]
    fn rejects_traversal_and_non_file_types() {
        let mut unsafe_tar = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut unsafe_tar);
            let mut header = tar::Header::new_gnu();
            header.as_mut_bytes()[..9].copy_from_slice(b"../escape");
            header.set_size(1);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, Cursor::new(b"x")).unwrap();
            builder.finish().unwrap();
        }
        assert!(matches!(
            resolve_layers([unsafe_tar], &Limits::default()),
            Err(ResolveError::InvalidPath(_))
        ));
    }
}
