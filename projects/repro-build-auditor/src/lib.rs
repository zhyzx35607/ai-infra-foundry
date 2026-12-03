use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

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

#[derive(Clone, Debug)]
pub struct Normalize {
    pub timestamps: bool,
    pub ownership: bool,
    /// Ignore archive entry order while comparing otherwise identical entries.
    pub archive_ordering: bool,
}

impl Default for Normalize {
    fn default() -> Self {
        Self {
            timestamps: false,
            ownership: false,
            archive_ordering: true,
        }
    }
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
    pub before_order: Option<usize>,
    pub after_order: Option<usize>,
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
    /// Zero-based order of regular file entries in the input.
    pub archive_order: Option<Vec<String>>,
}

impl Artifact {
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            archive_order: None,
        }
    }
}

pub fn load(path: &Path, limits: &Limits) -> io::Result<Artifact> {
    if path.is_dir() {
        load_directory(path, limits)
    } else {
        load_archive(path, limits)
    }
}

fn load_directory(root: &Path, limits: &Limits) -> io::Result<Artifact> {
    let mut artifact = Artifact::new();
    let mut stack = vec![PathBuf::new()];
    let mut seen_entries = 0usize;
    let mut expanded = 0u64;

    while let Some(relative) = stack.pop() {
        let directory = root.join(&relative);
        for item in fs::read_dir(directory)? {
            let item = item?;
            let path = relative.join(item.file_name());
            let metadata = fs::symlink_metadata(item.path())?;
            seen_entries = seen_entries
                .checked_add(1)
                .ok_or_else(|| invalid("entry count overflow"))?;
            enforce_archive_entry_count(seen_entries, limits)?;
            let raw_name = path
                .to_str()
                .ok_or_else(|| invalid("directory path is not valid UTF-8"))?;
            let name = safe_name(raw_name, limits.max_path_bytes)?;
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

            let size = metadata.len();
            let next_expanded = expanded
                .checked_add(size)
                .ok_or_else(|| invalid("expanded size overflow"))?;
            enforce_limits(artifact.entries.len() + 1, next_expanded, limits)?;

            let mut file = File::open(item.path())?;
            let sha256 = digest_reader(&mut file, size, limits.max_expanded_bytes - expanded)?;
            expanded = next_expanded;
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|duration| i64::try_from(duration.as_secs()).ok());
            insert_unique(
                &mut artifact,
                Entry {
                    path: name,
                    size,
                    sha256,
                    timestamp: modified,
                    uid: None,
                    gid: None,
                },
            )?;
        }
    }

    Ok(artifact)
}

fn load_archive(path: &Path, limits: &Limits) -> io::Result<Artifact> {
    let mut file = File::open(path)?;
    let lower = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut artifact = Artifact::new();
    let mut archive_order = Vec::new();
    let mut expanded = 0u64;

    if lower.ends_with(".zip") {
        preflight_zip_entry_count(&mut file, limits)?;
        let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;
        enforce_archive_entry_count(archive.len(), limits)?;

        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(zip_error)?;
            let is_dir = entry.is_dir();
            let name = if is_dir {
                safe_name_allow_root(entry.name(), limits.max_path_bytes)?
            } else {
                Some(safe_name(entry.name(), limits.max_path_bytes)?)
            };
            if entry.is_symlink() {
                return Err(invalid("archive contains a non-regular file"));
            }
            if is_dir {
                continue;
            }
            let name = name.expect("regular file paths cannot be archive roots");
            let mode = entry.unix_mode().unwrap_or_default() & 0o170000;
            if !entry.is_file() || (mode != 0 && mode != 0o100000) {
                return Err(invalid("archive contains a non-regular file"));
            }

            let size = entry.size();
            let next_expanded = expanded
                .checked_add(size)
                .ok_or_else(|| invalid("expanded size overflow"))?;
            enforce_limits(artifact.entries.len() + 1, next_expanded, limits)?;
            let sha256 = digest_reader(&mut entry, size, limits.max_expanded_bytes - expanded)?;
            expanded = next_expanded;
            let timestamp = match entry.last_modified() {
                Some(date) if date.is_valid() => Some(zip_timestamp(date)),
                Some(_) => return Err(invalid("archive contains an invalid timestamp")),
                None => None,
            };

            insert_unique(
                &mut artifact,
                Entry {
                    path: name.clone(),
                    size,
                    sha256,
                    timestamp,
                    uid: None,
                    gid: None,
                },
            )?;
            archive_order.push(name);
        }
    } else if lower.ends_with(".tar") || lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let decoder: Box<dyn Read> = if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            Box::new(flate2::read::GzDecoder::new(file))
        } else {
            Box::new(file)
        };
        let mut archive = tar::Archive::new(decoder);
        let entries = archive.entries()?;
        let mut archive_entry_count = 0usize;

        for item in entries {
            let mut entry = item?;
            archive_entry_count = archive_entry_count
                .checked_add(1)
                .ok_or_else(|| invalid("archive entry count overflow"))?;
            enforce_archive_entry_count(archive_entry_count, limits)?;

            let raw_path = entry
                .path()?
                .to_str()
                .ok_or_else(|| invalid("archive path is not valid UTF-8"))?
                .to_owned();
            let is_dir = entry.header().entry_type().is_dir();
            let name = if is_dir {
                safe_name_allow_root(&raw_path, limits.max_path_bytes)?
            } else {
                Some(safe_name(&raw_path, limits.max_path_bytes)?)
            };
            if is_dir {
                continue;
            }
            let name = name.expect("regular file paths cannot be archive roots");
            if !entry.header().entry_type().is_file() {
                return Err(invalid("archive contains a non-regular file"));
            }

            let size = entry.header().size()?;
            let next_expanded = expanded
                .checked_add(size)
                .ok_or_else(|| invalid("expanded size overflow"))?;
            enforce_limits(artifact.entries.len() + 1, next_expanded, limits)?;
            let sha256 = digest_reader(&mut entry, size, limits.max_expanded_bytes - expanded)?;
            expanded = next_expanded;
            let timestamp = i64::try_from(entry.header().mtime()?)
                .map_err(|_| invalid("archive timestamp is out of range"))?;
            let uid = entry.header().uid()?;
            let gid = entry.header().gid()?;

            insert_unique(
                &mut artifact,
                Entry {
                    path: name.clone(),
                    size,
                    sha256,
                    timestamp: Some(timestamp),
                    uid: Some(uid),
                    gid: Some(gid),
                },
            )?;
            archive_order.push(name);
        }
    } else {
        return Err(invalid("unsupported archive format"));
    }

    artifact.archive_order = Some(archive_order);
    Ok(artifact)
}

fn preflight_zip_entry_count(file: &mut File, limits: &Limits) -> io::Result<()> {
    const EOCD_SIGNATURE: &[u8; 4] = b"PK\x05\x06";
    const ZIP64_LOCATOR_SIGNATURE: &[u8; 4] = b"PK\x06\x07";
    const ZIP64_EOCD_SIGNATURE: &[u8; 4] = b"PK\x06\x06";
    const EOCD_FIXED_SIZE: usize = 22;
    const MAX_EOCD_SIZE: usize = EOCD_FIXED_SIZE + u16::MAX as usize;

    let file_size = file.seek(SeekFrom::End(0))?;
    let tail_size = usize::try_from(file_size.min(MAX_EOCD_SIZE as u64))
        .map_err(|_| invalid("archive is too large to inspect"))?;
    file.seek(SeekFrom::End(-(tail_size as i64)))?;
    let mut tail = vec![0; tail_size];
    file.read_exact(&mut tail)?;

    let eocd = tail
        .windows(4)
        .enumerate()
        .rev()
        .find_map(|(offset, signature)| {
            if signature != EOCD_SIGNATURE || offset + EOCD_FIXED_SIZE > tail.len() {
                return None;
            }
            let comment_len =
                usize::from(u16::from_le_bytes([tail[offset + 20], tail[offset + 21]]));
            (offset + EOCD_FIXED_SIZE + comment_len == tail.len()).then_some(offset)
        });
    let Some(eocd) = eocd else {
        return Ok(());
    };

    let count = u16::from_le_bytes([tail[eocd + 10], tail[eocd + 11]]);
    let count = if count != u16::MAX {
        u64::from(count)
    } else {
        let absolute_eocd = file_size - tail_size as u64 + eocd as u64;
        if absolute_eocd < 20 {
            return Err(invalid("missing ZIP64 locator"));
        }
        file.seek(SeekFrom::Start(absolute_eocd - 20))?;
        let mut locator = [0; 20];
        file.read_exact(&mut locator)?;
        if &locator[..4] != ZIP64_LOCATOR_SIGNATURE {
            return Err(invalid("missing ZIP64 locator"));
        }
        let zip64_eocd_offset = u64::from_le_bytes(
            locator[8..16]
                .try_into()
                .map_err(|_| invalid("invalid ZIP64 locator"))?,
        );
        file.seek(SeekFrom::Start(zip64_eocd_offset))?;
        let mut zip64_eocd = [0; 56];
        file.read_exact(&mut zip64_eocd)?;
        if &zip64_eocd[..4] != ZIP64_EOCD_SIGNATURE {
            return Err(invalid("invalid ZIP64 end record"));
        }
        u64::from_le_bytes(
            zip64_eocd[32..40]
                .try_into()
                .map_err(|_| invalid("invalid ZIP64 end record"))?,
        )
    };

    if count > limits.max_entries as u64 {
        return Err(invalid("entry limit exceeded"));
    }
    Ok(())
}

pub fn compare(before: &Artifact, after: &Artifact, normalize: &Normalize) -> Comparison {
    let paths: BTreeSet<_> = before
        .entries
        .keys()
        .chain(after.entries.keys())
        .cloned()
        .collect();
    let before_order = order_positions(before);
    let after_order = order_positions(after);
    let mut entries = Vec::new();
    let mut raw_different = false;
    let mut normalized_different = false;

    for path in paths {
        let left = before.entries.get(&path);
        let right = after.entries.get(&path);
        let left_order = before_order.get(path.as_str()).copied();
        let right_order = after_order.get(path.as_str()).copied();
        let order_different = before.archive_order.is_some()
            && after.archive_order.is_some()
            && left_order != right_order;
        let raw = left != right || order_different;
        let normalized = match (left, right) {
            (Some(a), Some(b)) => {
                a.size != b.size
                    || a.sha256 != b.sha256
                    || (!normalize.timestamps && a.timestamp != b.timestamp)
                    || (!normalize.ownership && (a.uid != b.uid || a.gid != b.gid))
                    || (!normalize.archive_ordering && order_different)
            }
            _ => true,
        };

        raw_different |= raw;
        normalized_different |= normalized;
        if raw || normalized {
            entries.push(EntryDifference {
                path,
                before: left.cloned(),
                after: right.cloned(),
                before_order: left_order,
                after_order: right_order,
                raw_different: raw,
                normalized_different: normalized,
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

fn order_positions(artifact: &Artifact) -> BTreeMap<&str, usize> {
    artifact
        .archive_order
        .iter()
        .flatten()
        .enumerate()
        .map(|(index, path)| (path.as_str(), index))
        .collect()
}

fn digest_reader(
    reader: &mut impl Read,
    expected: u64,
    remaining_limit: u64,
) -> io::Result<String> {
    if expected > remaining_limit {
        return Err(invalid("expanded size limit exceeded"));
    }

    let read_limit = expected.saturating_add(1);
    let mut limited = reader.take(read_limit);
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut read_total = 0u64;

    loop {
        let count = limited.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        read_total += count as u64;
        if read_total > expected {
            return Err(invalid("entry exceeds declared size"));
        }
        hash.update(&buffer[..count]);
    }

    if read_total != expected {
        return Err(invalid("entry size does not match declared size"));
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn safe_name(name: &str, max_bytes: usize) -> io::Result<String> {
    safe_name_allow_root(name, max_bytes)?.ok_or_else(|| invalid("empty entry path"))
}

fn safe_name_allow_root(name: &str, max_bytes: usize) -> io::Result<Option<String>> {
    if name.len() > max_bytes {
        return Err(invalid("path length limit exceeded"));
    }
    let portable = name.replace('\\', "/");
    let bytes = portable.as_bytes();
    if portable.starts_with('/')
        || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic())
    {
        return Err(invalid("unsafe archive path"));
    }

    let mut components = Vec::new();
    for component in portable.split('/') {
        match component {
            "" | "." => {}
            ".." => return Err(invalid("unsafe archive path")),
            value => components.push(value),
        }
    }
    if components.is_empty() {
        if !portable.is_empty()
            && portable
                .split('/')
                .all(|part| part.is_empty() || part == ".")
        {
            return Ok(None);
        }
        return Err(invalid("empty entry path"));
    }
    Ok(Some(components.join("/")))
}

fn insert_unique(artifact: &mut Artifact, entry: Entry) -> io::Result<()> {
    if artifact.entries.contains_key(&entry.path) {
        return Err(invalid("duplicate archive path"));
    }
    artifact.entries.insert(entry.path.clone(), entry);
    Ok(())
}

fn enforce_archive_entry_count(entries: usize, limits: &Limits) -> io::Result<()> {
    if entries > limits.max_entries {
        return Err(invalid("entry limit exceeded"));
    }
    Ok(())
}

fn enforce_limits(entries: usize, expanded: u64, limits: &Limits) -> io::Result<()> {
    enforce_archive_entry_count(entries, limits)?;
    if expanded > limits.max_expanded_bytes {
        return Err(invalid("expanded size limit exceeded"));
    }
    Ok(())
}

fn zip_timestamp(date: zip::DateTime) -> i64 {
    let year = i64::from(date.year());
    let month = i64::from(date.month());
    let day = i64::from(date.day());
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days_since_epoch = era * 146_097 + day_of_era - 719_468;
    days_since_epoch * 86_400
        + i64::from(date.hour()) * 3_600
        + i64::from(date.minute()) * 60
        + i64::from(date.second())
}

fn zip_error(error: zip::result::ZipError) -> io::Error {
    invalid(&error.to_string())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
