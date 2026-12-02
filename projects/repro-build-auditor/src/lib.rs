use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_entries: usize,
    pub max_expanded_bytes: u64,
    pub max_path_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_expanded_bytes: 8 * 1024 * 1024 * 1024,
            max_path_bytes: 4096,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Normalize {
    pub timestamps: bool,
    pub ownership: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub timestamp: Option<i64>,
    pub uid: Option<u64>,
    pub gid: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EntryDifference {
    pub path: String,
    pub before: Option<Entry>,
    pub after: Option<Entry>,
    pub raw_different: bool,
    pub normalized_different: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Comparison {
    pub status: String,
    pub raw_different: bool,
    pub normalized_different: bool,
    pub entries: Vec<EntryDifference>,
}

#[derive(Clone, Debug)]
pub struct Artifact {
    pub entries: BTreeMap<String, Entry>,
}

pub fn load(path: &Path, limits: &Limits) -> io::Result<Artifact> {
    if path.is_dir() {
        load_directory(path, limits)
    } else {
        load_archive(path, limits)
    }
}

fn load_directory(root: &Path, limits: &Limits) -> io::Result<Artifact> {
    let mut artifact = Artifact {
        entries: BTreeMap::new(),
    };
    let mut stack = vec![PathBuf::new()];
    let mut expanded = 0u64;
    while let Some(relative) = stack.pop() {
        let directory = root.join(&relative);
        for item in fs::read_dir(directory)? {
            let item = item?;
            let path = relative.join(item.file_name());
            let metadata = fs::symlink_metadata(item.path())?;
            if metadata.file_type().is_symlink() {
                return Err(invalid("directory contains a symlink"));
            }
            if metadata.is_dir() {
                stack.push(path);
                continue;
            }
            if !metadata.is_file() {
                return Err(invalid("directory contains a non-regular file"));
            }
            let name = safe_name(&path.to_string_lossy(), limits.max_path_bytes)?;
            expanded = expanded
                .checked_add(metadata.len())
                .ok_or_else(|| invalid("expanded size overflow"))?;
            enforce_limits(artifact.entries.len() + 1, expanded, limits)?;
            let mut file = File::open(item.path())?;
            let sha256 = digest_reader(&mut file, metadata.len())?;
            let modified = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            artifact.entries.insert(
                name.clone(),
                Entry {
                    path: name,
                    size: metadata.len(),
                    sha256,
                    timestamp: modified,
                    uid: None,
                    gid: None,
                },
            );
        }
    }
    Ok(artifact)
}

fn load_archive(path: &Path, limits: &Limits) -> io::Result<Artifact> {
    let file = File::open(path)?;
    let mut artifact = Artifact {
        entries: BTreeMap::new(),
    };
    let mut expanded = 0u64;
    let lower = path
        .file_name()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if lower.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(file).map_err(|e| invalid(&e.to_string()))?;
        if archive.len() > limits.max_entries {
            return Err(invalid("entry limit exceeded"));
        }
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|e| invalid(&e.to_string()))?;
            if entry.is_dir() {
                continue;
            }
            let name = safe_name(entry.name(), limits.max_path_bytes)?;
            let size = entry.size();
            expanded = expanded
                .checked_add(size)
                .ok_or_else(|| invalid("expanded size overflow"))?;
            enforce_limits(artifact.entries.len() + 1, expanded, limits)?;
            let sha256 = digest_reader(&mut entry, size)?;
            let timestamp = entry.last_modified().map(|date| {
                i64::from(date.year()) * 366 * 24 * 60 * 60
                    + i64::from(date.month()) * 31 * 24 * 60 * 60
                    + i64::from(date.day()) * 24 * 60 * 60
                    + i64::from(date.hour()) * 60 * 60
                    + i64::from(date.minute()) * 60
                    + i64::from(date.second())
            });
            insert_unique(
                &mut artifact,
                Entry {
                    path: name,
                    size,
                    sha256,
                    timestamp,
                    uid: None,
                    gid: None,
                },
            )?;
        }
    } else {
        let decoder: Box<dyn Read> = if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            Box::new(flate2::read::GzDecoder::new(file))
        } else {
            Box::new(file)
        };
        let mut archive = tar::Archive::new(decoder);
        let entries = archive.entries()?;
        for item in entries {
            let mut entry = item?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let raw_path = entry.path()?.to_string_lossy().into_owned();
            let name = safe_name(&raw_path, limits.max_path_bytes)?;
            let size = entry.header().size()?;
            expanded = expanded
                .checked_add(size)
                .ok_or_else(|| invalid("expanded size overflow"))?;
            enforce_limits(artifact.entries.len() + 1, expanded, limits)?;
            let sha256 = digest_reader(&mut entry, size)?;
            let timestamp = entry.header().mtime().ok().map(|v| v as i64);
            let uid = entry.header().uid().ok();
            let gid = entry.header().gid().ok();
            insert_unique(
                &mut artifact,
                Entry {
                    path: name,
                    size,
                    sha256,
                    timestamp,
                    uid,
                    gid,
                },
            )?;
        }
    }
    Ok(artifact)
}

pub fn compare(before: &Artifact, after: &Artifact, normalize: &Normalize) -> Comparison {
    let paths: std::collections::BTreeSet<_> = before
        .entries
        .keys()
        .chain(after.entries.keys())
        .cloned()
        .collect();
    let mut entries = Vec::new();
    let mut raw_different = false;
    let mut normalized_different = false;
    for path in paths {
        let left = before.entries.get(&path);
        let right = after.entries.get(&path);
        let raw = left != right;
        let norm = match (left, right) {
            (Some(a), Some(b)) => {
                a.size != b.size
                    || a.sha256 != b.sha256
                    || (!normalize.timestamps && a.timestamp != b.timestamp)
                    || (!normalize.ownership && (a.uid != b.uid || a.gid != b.gid))
            }
            _ => true,
        };
        raw_different |= raw;
        normalized_different |= norm;
        if raw || norm {
            entries.push(EntryDifference {
                path,
                before: left.cloned(),
                after: right.cloned(),
                raw_different: raw,
                normalized_different: norm,
            });
        }
    }
    let status = if !raw_different {
        "identical"
    } else if !normalized_different {
        "normalized-identical"
    } else {
        "differing"
    }
    .to_owned();
    Comparison {
        status,
        raw_different,
        normalized_different,
        entries,
    }
}

fn digest_reader(reader: &mut impl Read, expected: u64) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut read_total = 0u64;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        read_total += count as u64;
        hash.update(&buffer[..count]);
    }
    if read_total != expected {
        return Err(invalid("entry size does not match declared size"));
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn safe_name(name: &str, max_bytes: usize) -> io::Result<String> {
    if name.len() > max_bytes {
        return Err(invalid("path length limit exceeded"));
    }
    let path = Path::new(name);
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(invalid("unsafe archive path"));
    }
    let normalized = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if normalized.is_empty() {
        return Err(invalid("empty entry path"));
    }
    Ok(normalized)
}

fn insert_unique(artifact: &mut Artifact, entry: Entry) -> io::Result<()> {
    if artifact.entries.insert(entry.path.clone(), entry).is_some() {
        return Err(invalid("duplicate archive path"));
    }
    Ok(())
}
fn enforce_limits(entries: usize, expanded: u64, limits: &Limits) -> io::Result<()> {
    if entries > limits.max_entries {
        return Err(invalid("entry limit exceeded"));
    }
    if expanded > limits.max_expanded_bytes {
        return Err(invalid("expanded size limit exceeded"));
    }
    Ok(())
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
