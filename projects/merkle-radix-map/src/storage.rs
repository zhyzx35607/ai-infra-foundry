use crate::{Hash, Map, MAX_KEY_LEN, MAX_VALUE_LEN};
use std::collections::HashMap;
use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub type StorageResult<T> = Result<T, Box<dyn Error>>;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A local content-addressed node store with named immutable root snapshots.
pub struct Repository {
    root: PathBuf,
    nodes: PathBuf,
    snapshots: PathBuf,
}

impl Repository {
    pub fn open(root: impl AsRef<Path>) -> StorageResult<Self> {
        let root = root.as_ref().to_path_buf();
        let nodes = root.join("nodes");
        let snapshots = root.join("snapshots");
        fs::create_dir_all(&nodes)?;
        fs::create_dir_all(&snapshots)?;
        Ok(Self {
            root,
            nodes,
            snapshots,
        })
    }

    pub fn save_snapshot(&self, name: &str, map: &Map) -> StorageResult<()> {
        validate_snapshot_name(name)?;

        for (hash, bytes) in map.node_records() {
            let path = self.node_path(&hash);
            if path.exists() {
                let existing = read_bounded(&path, max_node_bytes())?;
                if existing != bytes {
                    return Err(invalid_data(
                        "existing content-addressed node has different bytes",
                    )
                    .into());
                }
            } else {
                write_atomic(&path, &bytes)?;
            }
        }

        let root = hex::encode(map.root_hash());
        let mut manifest = root.into_bytes();
        manifest.push(b'\n');
        write_atomic_new(&self.snapshot_path(name), &manifest)?;
        Ok(())
    }

    pub fn load_snapshot(&self, name: &str) -> StorageResult<Map> {
        validate_snapshot_name(name)?;
        let manifest = fs::read_to_string(self.snapshot_path(name))?;
        let root = parse_hash(manifest.trim())?;
        let empty_root = Map::new().root_hash();
        let mut records = HashMap::new();
        let mut pending = vec![root];

        while let Some(hash) = pending.pop() {
            if records.contains_key(&hash) {
                continue;
            }
            let path = self.node_path(&hash);
            if !path.exists() {
                if hash == empty_root {
                    continue;
                }
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "missing node {} referenced by snapshot {name}",
                        hex::encode(hash)
                    ),
                )
                .into());
            }

            let bytes = read_bounded(&path, max_node_bytes())?;
            let children = child_hashes(&bytes)?;
            records.insert(hash, bytes);
            pending.extend(children);
        }

        Ok(Map::from_node_records(root, &records)?)
    }

    pub fn export_snapshot(&self, name: &str, output: impl AsRef<Path>) -> StorageResult<usize> {
        let map = self.load_snapshot(name)?;
        let output = output.as_ref();
        let exported_nodes = output.join("nodes");
        fs::create_dir_all(&exported_nodes)?;

        let records = map.node_records();
        for (hash, bytes) in &records {
            write_atomic(&exported_nodes.join(hex::encode(hash)), bytes)?;
        }

        let metadata = serde_json::json!({
            "format": "merkle-radix-map-snapshot-v1",
            "root": hex::encode(map.root_hash()),
            "entries": map.len(),
            "nodes": records.len(),
        });
        let mut bytes = serde_json::to_vec_pretty(&metadata)?;
        bytes.push(b'\n');
        write_atomic(&output.join("snapshot.json"), &bytes)?;
        Ok(records.len())
    }

    pub fn root_dir(&self) -> &Path {
        &self.root
    }

    fn snapshot_path(&self, name: &str) -> PathBuf {
        self.snapshots.join(format!("{name}.root"))
    }

    fn node_path(&self, hash: &Hash) -> PathBuf {
        self.nodes.join(hex::encode(hash))
    }
}

fn validate_snapshot_name(name: &str) -> io::Result<()> {
    let safe = !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if safe {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "snapshot names may contain only ASCII letters, digits, '.', '_' and '-'",
        ))
    }
}

fn parse_hash(text: &str) -> io::Result<Hash> {
    let decoded = hex::decode(text).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "snapshot root is not hexadecimal",
        )
    })?;
    decoded
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "snapshot root must be 32 bytes"))
}

fn max_node_bytes() -> usize {
    4 + 2 + MAX_KEY_LEN + 1 + 4 + MAX_VALUE_LEN + 2 + 256 * 33
}

fn read_bounded(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    if size > max_bytes as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "node encoding exceeds the configured size bound",
        ));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "node encoding exceeds the configured size bound",
        ));
    }
    Ok(bytes)
}

/// Reads only the canonical framing needed to discover outgoing references.
/// Full canonical and hash validation is performed by `Map::from_node_records`.
fn child_hashes(bytes: &[u8]) -> io::Result<Vec<Hash>> {
    let mut cursor = 0;
    if take(bytes, &mut cursor, 4)? != b"MRN1" {
        return Err(invalid_data("node has an unknown encoding version"));
    }
    let prefix_len = usize::from(read_u16(bytes, &mut cursor)?);
    take(bytes, &mut cursor, prefix_len)?;
    let value_tag = *take(bytes, &mut cursor, 1)?
        .first()
        .ok_or_else(|| invalid_data("node value tag is missing"))?;
    match value_tag {
        0 => {}
        1 => {
            let value_len = read_u32(bytes, &mut cursor)? as usize;
            if value_len > MAX_VALUE_LEN {
                return Err(invalid_data("node value exceeds configured limit"));
            }
            take(bytes, &mut cursor, value_len)?;
        }
        _ => return Err(invalid_data("node value tag is invalid")),
    }

    let child_count = usize::from(read_u16(bytes, &mut cursor)?);
    if child_count > 256 {
        return Err(invalid_data("node has too many children"));
    }
    let mut children = Vec::with_capacity(child_count);
    for _ in 0..child_count {
        take(bytes, &mut cursor, 1)?;
        let encoded = take(bytes, &mut cursor, 32)?;
        let hash = encoded
            .try_into()
            .map_err(|_| invalid_data("child hash has an invalid length"))?;
        children.push(hash);
    }
    if cursor != bytes.len() {
        return Err(invalid_data("node encoding has trailing bytes"));
    }
    Ok(children)
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, len: usize) -> io::Result<&'a [u8]> {
    let end = cursor
        .checked_add(len)
        .ok_or_else(|| invalid_data("node encoding length overflow"))?;
    let slice = bytes
        .get(*cursor..end)
        .ok_or_else(|| invalid_data("node encoding is truncated"))?;
    *cursor = end;
    Ok(slice)
}

fn read_u16(bytes: &[u8], cursor: &mut usize) -> io::Result<u16> {
    let encoded: [u8; 2] = take(bytes, cursor, 2)?
        .try_into()
        .map_err(|_| invalid_data("u16 field is truncated"))?;
    Ok(u16::from_be_bytes(encoded))
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> io::Result<u32> {
    let encoded: [u8; 4] = take(bytes, cursor, 4)?
        .try_into()
        .map_err(|_| invalid_data("u32 field is truncated"))?;
    Ok(u32::from_be_bytes(encoded))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "output path has no parent"))?;
    fs::create_dir_all(parent)?;
    let (temp_path, mut file) = loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(".tmp-{}-{sequence}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => break (temp_path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };

    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        match fs::rename(&temp_path, path) {
            Ok(()) => Ok(()),
            Err(error) if path.exists() => {
                let existing = fs::read(path)?;
                if existing == bytes {
                    fs::remove_file(&temp_path)?;
                    Ok(())
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn write_atomic_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "output path has no parent"))?;
    fs::create_dir_all(parent)?;
    let (temp_path, mut file) = loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(".tmp-{}-{sequence}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => break (temp_path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };

    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        match fs::hard_link(&temp_path, path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read(path)? == bytes {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "snapshot name already refers to a different root",
                    ))
                }
            }
            Err(error) => Err(error),
        }
    })();
    let remove_result = fs::remove_file(&temp_path);
    if result.is_err() {
        let _ = remove_result;
    } else {
        remove_result?;
    }
    result
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
