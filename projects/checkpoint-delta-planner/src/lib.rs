use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

pub const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_TENSORS: usize = 100_000;
pub const MAX_RANGES: usize = 1_000_000;
pub const MAX_SHAPE_DIMS: usize = 32;
pub const MAX_CHUNK_SIZE: u64 = 64 * 1024 * 1024;
pub const MAX_TENSOR_BYTES: u64 = 1 << 40;

#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct BoundedVec<T, const LIMIT: usize>(pub Vec<T>);

impl<'de, T, const LIMIT: usize> Deserialize<'de> for BoundedVec<T, LIMIT>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct BoundedVecVisitor<T, const LIMIT: usize>(std::marker::PhantomData<T>);

        impl<'de, T, const LIMIT: usize> Visitor<'de> for BoundedVecVisitor<T, LIMIT>
        where
            T: Deserialize<'de>,
        {
            type Value = BoundedVec<T, LIMIT>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "a sequence with at most {LIMIT} items")
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element()? {
                    if values.len() == LIMIT {
                        return Err(de::Error::custom(format!(
                            "sequence exceeds the limit of {LIMIT} items"
                        )));
                    }
                    values.push(value);
                }
                Ok(BoundedVec(values))
            }
        }

        deserializer.deserialize_seq(BoundedVecVisitor::<T, LIMIT>(std::marker::PhantomData))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotManifest {
    pub snapshot_id: String,
    pub tensors: BoundedVec<TensorManifest, MAX_TENSORS>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TensorManifest {
    pub name: String,
    pub dtype: String,
    pub shape: BoundedVec<u64, MAX_SHAPE_DIMS>,
    pub byte_length: u64,
    pub sha256: String,
    pub file: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChunkKind {
    Reused,
    Changed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeltaChunk {
    pub target_offset: u64,
    pub length: u64,
    pub sha256: String,
    pub kind: ChunkKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_tensor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_offset: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TensorDelta {
    pub name: String,
    pub dtype: String,
    pub shape: BoundedVec<u64, MAX_SHAPE_DIMS>,
    pub byte_length: u64,
    pub sha256: String,
    pub chunks: BoundedVec<DeltaChunk, MAX_RANGES>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostSummary {
    pub base_bytes: u64,
    pub target_bytes: u64,
    pub reused_bytes: u64,
    pub changed_bytes: u64,
    pub stored_bytes: u64,
    pub metadata_bytes: u64,
    pub incremental_storage_bytes: u64,
    pub transfer_payload_bytes: u64,
    pub transfer_bytes: u64,
    pub restore_bytes: u64,
    pub estimated_storage_ns: u64,
    pub estimated_transfer_ns: u64,
    pub estimated_restore_ns: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostAssumptions {
    pub chunk_size: u64,
    pub compression_ratio: f64,
    pub storage_bandwidth_bytes_per_s: u64,
    pub transfer_bandwidth_bytes_per_s: u64,
    pub restore_bandwidth_bytes_per_s: u64,
    pub metadata_model: String,
    pub compression_model: String,
    pub transfer_model: String,
    pub restore_model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeltaManifest {
    pub version: u32,
    pub base_snapshot_id: String,
    pub target_snapshot_id: String,
    pub assumptions: CostAssumptions,
    pub summary: CostSummary,
    pub tensors: BoundedVec<TensorDelta, MAX_TENSORS>,
}

#[derive(Debug, Clone, Copy)]
pub struct PlannerConfig {
    pub chunk_size: u64,
    pub compression_ratio: f64,
    pub storage_bandwidth_bytes_per_s: u64,
    pub transfer_bandwidth_bytes_per_s: u64,
    pub restore_bandwidth_bytes_per_s: u64,
}

#[derive(Debug, Clone)]
struct ChunkDigest {
    offset: u64,
    length: u64,
    sha256: String,
}

#[derive(Debug, Clone)]
struct BaseReference {
    tensor_name: String,
    offset: u64,
}

struct LimitedReader<R> {
    inner: R,
    limit: u64,
    consumed: u64,
}

struct SizeLimitWriter {
    written: u64,
}

impl io::Write for SizeLimitWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let next = self
            .written
            .checked_add(buffer.len() as u64)
            .ok_or_else(|| io::Error::other("serialized delta size overflow"))?;
        if next >= MAX_MANIFEST_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("delta manifest exceeds the {MAX_MANIFEST_BYTES}-byte limit"),
            ));
        }
        self.written = next;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.consumed == self.limit {
            let mut extra = [0_u8; 1];
            return match self.inner.read(&mut extra)? {
                0 => Ok(0),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("manifest exceeds the {MAX_MANIFEST_BYTES}-byte limit"),
                )),
            };
        }
        let remaining = (self.limit - self.consumed) as usize;
        let read_limit = buffer.len().min(remaining);
        let count = self.inner.read(&mut buffer[..read_limit])?;
        self.consumed += count as u64;
        Ok(count)
    }
}

fn read_manifest<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if file
        .metadata()
        .map_err(|error| format!("{}: {error}", path.display()))?
        .len()
        > MAX_MANIFEST_BYTES
    {
        return Err(format!(
            "{}: manifest exceeds the {MAX_MANIFEST_BYTES}-byte limit",
            path.display()
        ));
    }
    let bounded = LimitedReader {
        inner: BufReader::new(file),
        limit: MAX_MANIFEST_BYTES,
        consumed: 0,
    };
    let mut deserializer = serde_json::Deserializer::from_reader(bounded);
    let value = T::deserialize(&mut deserializer)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    deserializer
        .end()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(value)
}

pub fn load_snapshot(path: &Path) -> Result<SnapshotManifest, String> {
    let manifest: SnapshotManifest = read_manifest(path)?;
    validate_snapshot(&manifest)?;
    Ok(manifest)
}

pub fn load_delta(path: &Path) -> Result<DeltaManifest, String> {
    let manifest: DeltaManifest = read_manifest(path)?;
    validate_delta_metadata(&manifest)?;
    Ok(manifest)
}

fn validate_snapshot(manifest: &SnapshotManifest) -> Result<(), String> {
    validate_identifier(&manifest.snapshot_id, "snapshot_id", 256)?;
    if manifest.tensors.0.len() > MAX_TENSORS {
        return Err(format!("tensor count exceeds limit of {MAX_TENSORS}"));
    }
    let mut names = BTreeSet::new();
    for tensor in &manifest.tensors.0 {
        validate_identifier(&tensor.name, "tensor name", 512)?;
        if !names.insert(tensor.name.as_str()) {
            return Err(format!("duplicate tensor name {:?}", tensor.name));
        }
        validate_identifier(&tensor.dtype, "dtype", 64)?;
        if tensor.shape.0.len() > MAX_SHAPE_DIMS {
            return Err(format!(
                "tensor {:?} has too many shape dimensions",
                tensor.name
            ));
        }
        if tensor.byte_length > MAX_TENSOR_BYTES {
            return Err(format!(
                "tensor {:?} exceeds the {MAX_TENSOR_BYTES}-byte limit",
                tensor.name
            ));
        }
        let declared_hash = parse_sha256(&tensor.sha256)
            .map_err(|error| format!("tensor {:?}: {error}", tensor.name))?;
        if hex(&declared_hash) != tensor.sha256.to_ascii_lowercase() {
            return Err(format!(
                "tensor {:?} has a non-canonical SHA-256",
                tensor.name
            ));
        }
        validate_relative_file(&tensor.file)
            .map_err(|error| format!("tensor {:?}: {error}", tensor.name))?;
        let elements = tensor
            .shape
            .0
            .iter()
            .try_fold(1_u64, |product, dimension| product.checked_mul(*dimension))
            .ok_or_else(|| format!("tensor {:?} shape size overflows", tensor.name))?;
        if let Some(element_size) = dtype_size(&tensor.dtype) {
            let expected = elements
                .checked_mul(element_size)
                .ok_or_else(|| format!("tensor {:?} shape size overflows", tensor.name))?;
            if expected != tensor.byte_length {
                return Err(format!(
                    "tensor {:?} declares {} bytes but shape and dtype require {expected}",
                    tensor.name, tensor.byte_length
                ));
            }
        }
    }
    Ok(())
}

fn validate_delta_metadata(delta: &DeltaManifest) -> Result<(), String> {
    if delta.version != 1 {
        return Err(format!("unsupported delta version {}", delta.version));
    }
    validate_identifier(&delta.base_snapshot_id, "base_snapshot_id", 256)?;
    validate_identifier(&delta.target_snapshot_id, "target_snapshot_id", 256)?;
    validate_config(&PlannerConfig {
        chunk_size: delta.assumptions.chunk_size,
        compression_ratio: delta.assumptions.compression_ratio,
        storage_bandwidth_bytes_per_s: delta.assumptions.storage_bandwidth_bytes_per_s,
        transfer_bandwidth_bytes_per_s: delta.assumptions.transfer_bandwidth_bytes_per_s,
        restore_bandwidth_bytes_per_s: delta.assumptions.restore_bandwidth_bytes_per_s,
    })?;
    if delta.assumptions.metadata_model
        != "128 fixed bytes + 64 bytes per tensor + 96 bytes per range"
        || delta.assumptions.compression_model
            != "changed payload bytes multiplied by the configured ratio and rounded up; no compression is performed"
        || delta.assumptions.transfer_model
            != "compressed changed payload plus modeled metadata bytes divided by the configured transfer bandwidth"
        || delta.assumptions.restore_model
            != "all target logical bytes are read once at the configured restore bandwidth; hash and decompression CPU costs are excluded"
    {
        return Err("delta contains an unsupported cost-model description".into());
    }
    if delta.tensors.0.len() > MAX_TENSORS {
        return Err(format!("tensor count exceeds limit of {MAX_TENSORS}"));
    }
    let mut tensor_names = BTreeSet::new();
    let mut range_count = 0_usize;
    for tensor in &delta.tensors.0 {
        validate_identifier(&tensor.name, "tensor name", 512)?;
        if !tensor_names.insert(tensor.name.as_str()) {
            return Err(format!("duplicate tensor delta {:?}", tensor.name));
        }
        validate_identifier(&tensor.dtype, "dtype", 64)?;
        if tensor.shape.0.len() > MAX_SHAPE_DIMS {
            return Err(format!(
                "tensor {:?} has too many shape dimensions",
                tensor.name
            ));
        }
        if tensor.byte_length > MAX_TENSOR_BYTES {
            return Err(format!(
                "tensor {:?} exceeds the {MAX_TENSOR_BYTES}-byte limit",
                tensor.name
            ));
        }
        parse_sha256(&tensor.sha256)
            .map_err(|error| format!("tensor {:?}: {error}", tensor.name))?;
        range_count = range_count
            .checked_add(tensor.chunks.0.len())
            .ok_or_else(|| "range count overflow".to_string())?;
        if range_count > MAX_RANGES {
            return Err(format!("range count exceeds limit of {MAX_RANGES}"));
        }
        for chunk in &tensor.chunks.0 {
            if chunk.length == 0 || chunk.length > delta.assumptions.chunk_size {
                return Err(format!(
                    "tensor {:?} contains a zero-length or oversized range",
                    tensor.name
                ));
            }
            parse_sha256(&chunk.sha256)
                .map_err(|error| format!("tensor {:?} range: {error}", tensor.name))?;
            match chunk.kind {
                ChunkKind::Reused => {
                    let base_name = chunk.base_tensor.as_deref().ok_or_else(|| {
                        format!("tensor {:?} reused range lacks base_tensor", tensor.name)
                    })?;
                    validate_identifier(base_name, "base tensor name", 512)?;
                    if chunk.base_offset.is_none()
                        || chunk.snapshot_file.is_some()
                        || chunk.snapshot_offset.is_some()
                    {
                        return Err(format!(
                            "tensor {:?} has inconsistent reused range source",
                            tensor.name
                        ));
                    }
                }
                ChunkKind::Changed => {
                    let file = chunk.snapshot_file.as_deref().ok_or_else(|| {
                        format!("tensor {:?} changed range lacks snapshot_file", tensor.name)
                    })?;
                    validate_relative_file(file)?;
                    if chunk.snapshot_offset.is_none()
                        || chunk.base_tensor.is_some()
                        || chunk.base_offset.is_some()
                    {
                        return Err(format!(
                            "tensor {:?} has inconsistent changed range source",
                            tensor.name
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_identifier(value: &str, label: &str, max_bytes: usize) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if value.len() > max_bytes {
        return Err(format!("{label} exceeds the {max_bytes}-byte limit"));
    }
    Ok(())
}

fn validate_relative_file(value: &str) -> Result<(), String> {
    validate_identifier(value, "file path", 1024)?;
    let path = Path::new(value);
    if path.is_absolute()
        || value.contains('\\')
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "file path {value:?} must stay inside its manifest directory"
        ));
    }
    Ok(())
}

fn dtype_size(dtype: &str) -> Option<u64> {
    match dtype.to_ascii_lowercase().as_str() {
        "bool" | "boolean" | "int8" | "uint8" | "float8" | "fp8" => Some(1),
        "int16" | "uint16" | "float16" | "bfloat16" | "fp16" | "bf16" => Some(2),
        "int32" | "uint32" | "float32" | "fp32" => Some(4),
        "int64" | "uint64" | "float64" | "fp64" => Some(8),
        _ => None,
    }
}

fn parse_sha256(value: &str) -> Result<[u8; 32], String> {
    let bytes = value.as_bytes();
    if bytes.len() != 64 {
        return Err("SHA-256 must contain exactly 64 hexadecimal characters".into());
    }
    let mut digest = [0_u8; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        let start = index * 2;
        let high = hex_nibble(bytes[start])
            .ok_or_else(|| "SHA-256 contains a non-hexadecimal character".to_string())?;
        let low = hex_nibble(bytes[start + 1])
            .ok_or_else(|| "SHA-256 contains a non-hexadecimal character".to_string())?;
        *byte = (high << 4) | low;
    }
    Ok(digest)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn resolve_file(manifest_path: &Path, relative: &str) -> Result<PathBuf, String> {
    validate_relative_file(relative)?;
    let root = manifest_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()
        .map_err(|error| format!("{}: {error}", manifest_path.display()))?;
    let path = root.join(relative);
    let canonical = path
        .canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !canonical.starts_with(&root) {
        return Err(format!(
            "{} resolves outside its manifest directory",
            path.display()
        ));
    }
    let metadata =
        fs::metadata(&canonical).map_err(|error| format!("{}: {error}", canonical.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", canonical.display()));
    }
    Ok(canonical)
}

fn hash_tensor(
    path: &Path,
    declared_length: u64,
    chunk_size: u64,
) -> Result<(String, Vec<ChunkDigest>), String> {
    if declared_length > MAX_TENSOR_BYTES {
        return Err(format!("tensor {} exceeds the byte limit", path.display()));
    }
    let mut file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let actual_length = file
        .metadata()
        .map_err(|error| format!("{}: {error}", path.display()))?
        .len();
    if actual_length != declared_length {
        return Err(format!(
            "{} has {actual_length} bytes, manifest declares {declared_length}",
            path.display()
        ));
    }
    let count = if declared_length == 0 {
        0
    } else {
        declared_length
            .checked_add(chunk_size - 1)
            .ok_or_else(|| "chunk count overflow".to_string())?
            / chunk_size
    };
    if count > MAX_RANGES as u64 {
        return Err(format!(
            "tensor {} requires too many ranges",
            path.display()
        ));
    }
    let mut whole_hasher = Sha256::new();
    let mut chunks = Vec::with_capacity(count as usize);
    let mut offset = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    while offset < declared_length {
        let length = (declared_length - offset).min(chunk_size);
        let mut remaining = length;
        let mut chunk_hasher = Sha256::new();
        while remaining > 0 {
            let amount = buffer.len().min(remaining as usize);
            file.read_exact(&mut buffer[..amount])
                .map_err(|error| format!("{}: {error}", path.display()))?;
            whole_hasher.update(&buffer[..amount]);
            chunk_hasher.update(&buffer[..amount]);
            remaining -= amount as u64;
        }
        chunks.push(ChunkDigest {
            offset,
            length,
            sha256: hex(&chunk_hasher.finalize()),
        });
        offset = offset
            .checked_add(length)
            .ok_or_else(|| "tensor offset overflow".to_string())?;
    }
    let mut extra = [0_u8; 1];
    if file
        .read(&mut extra)
        .map_err(|error| format!("{}: {error}", path.display()))?
        != 0
    {
        return Err(format!("{} grew while being read", path.display()));
    }
    Ok((hex(&whole_hasher.finalize()), chunks))
}

fn validate_tensor_content(
    manifest_path: &Path,
    tensor: &TensorManifest,
    chunk_size: u64,
) -> Result<(String, Vec<ChunkDigest>), String> {
    let path = resolve_file(manifest_path, &tensor.file)
        .map_err(|error| format!("tensor {:?}: {error}", tensor.name))?;
    let (actual_hash, chunks) = hash_tensor(&path, tensor.byte_length, chunk_size)
        .map_err(|error| format!("tensor {:?}: {error}", tensor.name))?;
    if actual_hash != tensor.sha256.to_ascii_lowercase() {
        return Err(format!(
            "tensor {:?} SHA-256 does not match its file",
            tensor.name
        ));
    }
    Ok((actual_hash, chunks))
}

fn validate_config(config: &PlannerConfig) -> Result<(), String> {
    if config.chunk_size == 0 || config.chunk_size > MAX_CHUNK_SIZE {
        return Err(format!(
            "chunk size must be between 1 and {MAX_CHUNK_SIZE} bytes"
        ));
    }
    if !config.compression_ratio.is_finite()
        || config.compression_ratio <= 0.0
        || config.compression_ratio > 1.0
    {
        return Err("compression ratio must be finite and in (0, 1]".into());
    }
    if config.storage_bandwidth_bytes_per_s == 0
        || config.transfer_bandwidth_bytes_per_s == 0
        || config.restore_bandwidth_bytes_per_s == 0
    {
        return Err("storage, transfer, and restore bandwidth must be positive".into());
    }
    Ok(())
}

fn compressed_bytes(raw_bytes: u64, ratio: f64) -> Result<u64, String> {
    let estimate = (raw_bytes as f64 * ratio).ceil();
    if !estimate.is_finite() || estimate > u64::MAX as f64 {
        return Err("compressed byte estimate overflows".into());
    }
    Ok(estimate as u64)
}

fn duration_ns(bytes: u64, bandwidth: u64) -> Result<u64, String> {
    let estimate = (bytes as f64 / bandwidth as f64 * 1_000_000_000.0).ceil();
    if !estimate.is_finite() || estimate > u64::MAX as f64 {
        return Err("time estimate overflows".into());
    }
    Ok(estimate as u64)
}

pub fn compare_snapshots(
    base_path: &Path,
    target_path: &Path,
    config: PlannerConfig,
) -> Result<DeltaManifest, String> {
    validate_config(&config)?;
    let base = load_snapshot(base_path)?;
    let target = load_snapshot(target_path)?;
    let mut base_tensors: Vec<_> = base.tensors.0.iter().collect();
    base_tensors.sort_by(|left, right| left.name.cmp(&right.name));
    let mut target_tensors: Vec<_> = target.tensors.0.iter().collect();
    target_tensors.sort_by(|left, right| left.name.cmp(&right.name));

    let mut base_bytes = 0_u64;
    let mut target_bytes = 0_u64;
    let mut base_references: BTreeMap<(u64, String), BaseReference> = BTreeMap::new();
    let mut base_range_count = 0_usize;
    for tensor in base_tensors {
        base_bytes = base_bytes
            .checked_add(tensor.byte_length)
            .ok_or_else(|| "base snapshot byte total overflow".to_string())?;
        let (_, chunks) = validate_tensor_content(base_path, tensor, config.chunk_size)?;
        for chunk in chunks {
            base_range_count = base_range_count
                .checked_add(1)
                .ok_or_else(|| "base range count overflow".to_string())?;
            if base_range_count > MAX_RANGES {
                return Err(format!("base range count exceeds limit of {MAX_RANGES}"));
            }
            base_references
                .entry((chunk.length, chunk.sha256))
                .or_insert(BaseReference {
                    tensor_name: tensor.name.clone(),
                    offset: chunk.offset,
                });
        }
    }

    let mut delta_tensors = Vec::with_capacity(target_tensors.len());
    let mut reused_bytes = 0_u64;
    let mut changed_bytes = 0_u64;
    let mut range_count = 0_usize;
    for tensor in target_tensors {
        target_bytes = target_bytes
            .checked_add(tensor.byte_length)
            .ok_or_else(|| "target snapshot byte total overflow".to_string())?;
        let (_, digests) = validate_tensor_content(target_path, tensor, config.chunk_size)?;
        let mut chunks = Vec::with_capacity(digests.len());
        for digest in digests {
            let key = (digest.length, digest.sha256.clone());
            let (kind, base_tensor, base_offset, snapshot_file, snapshot_offset) =
                if let Some(reference) = base_references.get(&key) {
                    reused_bytes = reused_bytes
                        .checked_add(digest.length)
                        .ok_or_else(|| "reused byte total overflow".to_string())?;
                    (
                        ChunkKind::Reused,
                        Some(reference.tensor_name.clone()),
                        Some(reference.offset),
                        None,
                        None,
                    )
                } else {
                    changed_bytes = changed_bytes
                        .checked_add(digest.length)
                        .ok_or_else(|| "changed byte total overflow".to_string())?;
                    (
                        ChunkKind::Changed,
                        None,
                        None,
                        Some(tensor.file.clone()),
                        Some(digest.offset),
                    )
                };
            chunks.push(DeltaChunk {
                target_offset: digest.offset,
                length: digest.length,
                sha256: digest.sha256,
                kind,
                base_tensor,
                base_offset,
                snapshot_file,
                snapshot_offset,
            });
        }
        range_count = range_count
            .checked_add(chunks.len())
            .ok_or_else(|| "range count overflow".to_string())?;
        if range_count > MAX_RANGES {
            return Err(format!("range count exceeds limit of {MAX_RANGES}"));
        }
        delta_tensors.push(TensorDelta {
            name: tensor.name.clone(),
            dtype: tensor.dtype.clone(),
            shape: BoundedVec(tensor.shape.0.clone()),
            byte_length: tensor.byte_length,
            sha256: tensor.sha256.to_ascii_lowercase(),
            chunks: BoundedVec(chunks),
        });
    }

    let stored_bytes = compressed_bytes(changed_bytes, config.compression_ratio)?;
    let metadata_bytes = 128_u64
        .checked_add(
            (delta_tensors.len() as u64)
                .checked_mul(64)
                .ok_or_else(|| "metadata estimate overflow".to_string())?,
        )
        .and_then(|value| value.checked_add((range_count as u64).checked_mul(96)?))
        .ok_or_else(|| "metadata estimate overflow".to_string())?;
    let incremental_storage_bytes = stored_bytes
        .checked_add(metadata_bytes)
        .ok_or_else(|| "incremental storage estimate overflow".to_string())?;
    let assumptions = CostAssumptions {
        chunk_size: config.chunk_size,
        compression_ratio: config.compression_ratio,
        storage_bandwidth_bytes_per_s: config.storage_bandwidth_bytes_per_s,
        transfer_bandwidth_bytes_per_s: config.transfer_bandwidth_bytes_per_s,
        restore_bandwidth_bytes_per_s: config.restore_bandwidth_bytes_per_s,
        metadata_model: "128 fixed bytes + 64 bytes per tensor + 96 bytes per range".into(),
        compression_model: "changed payload bytes multiplied by the configured ratio and rounded up; no compression is performed".into(),
        transfer_model: "compressed changed payload plus modeled metadata bytes divided by the configured transfer bandwidth".into(),
        restore_model: "all target logical bytes are read once at the configured restore bandwidth; hash and decompression CPU costs are excluded".into(),
    };
    let summary = CostSummary {
        base_bytes,
        target_bytes,
        reused_bytes,
        changed_bytes,
        stored_bytes,
        metadata_bytes,
        incremental_storage_bytes,
        transfer_payload_bytes: stored_bytes,
        transfer_bytes: incremental_storage_bytes,
        restore_bytes: target_bytes,
        estimated_storage_ns: duration_ns(
            incremental_storage_bytes,
            config.storage_bandwidth_bytes_per_s,
        )?,
        estimated_transfer_ns: duration_ns(
            incremental_storage_bytes,
            config.transfer_bandwidth_bytes_per_s,
        )?,
        estimated_restore_ns: duration_ns(target_bytes, config.restore_bandwidth_bytes_per_s)?,
    };
    let delta = DeltaManifest {
        version: 1,
        base_snapshot_id: base.snapshot_id,
        target_snapshot_id: target.snapshot_id,
        assumptions,
        summary,
        tensors: BoundedVec(delta_tensors),
    };
    serde_json::to_writer(SizeLimitWriter { written: 0 }, &delta)
        .map_err(|error| format!("delta serialization failed: {error}"))?;
    Ok(delta)
}

fn hash_range_into(
    path: &Path,
    offset: u64,
    length: u64,
    whole_hasher: &mut Sha256,
) -> Result<String, String> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| "range offset overflow".to_string())?;
    let mut file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let size = file
        .metadata()
        .map_err(|error| format!("{}: {error}", path.display()))?
        .len();
    if end > size {
        return Err(format!("range [{offset}, {end}) exceeds {} bytes", size));
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let mut remaining = length;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        let amount = buffer.len().min(remaining as usize);
        file.read_exact(&mut buffer[..amount])
            .map_err(|error| format!("{}: {error}", path.display()))?;
        hasher.update(&buffer[..amount]);
        whole_hasher.update(&buffer[..amount]);
        remaining -= amount as u64;
    }
    Ok(hex(&hasher.finalize()))
}

fn validate_range_partition(tensor: &TensorDelta, chunk_size: u64) -> Result<(), String> {
    let expected_count = if tensor.byte_length == 0 {
        0
    } else {
        tensor.byte_length.div_ceil(chunk_size)
    };
    if tensor.chunks.0.len() as u64 != expected_count {
        return Err(format!(
            "tensor {:?} has an incomplete range list",
            tensor.name
        ));
    }
    let mut expected_offset = 0_u64;
    for chunk in &tensor.chunks.0 {
        let expected_length = (tensor.byte_length - expected_offset).min(chunk_size);
        if chunk.target_offset != expected_offset || chunk.length != expected_length {
            return Err(format!(
                "tensor {:?} ranges do not form the canonical partition",
                tensor.name
            ));
        }
        expected_offset = expected_offset
            .checked_add(chunk.length)
            .ok_or_else(|| "range end overflow".to_string())?;
    }
    if expected_offset != tensor.byte_length {
        return Err(format!(
            "tensor {:?} ranges do not cover its declared size",
            tensor.name
        ));
    }
    Ok(())
}

pub fn verify_reconstruction(
    base_path: &Path,
    target_path: &Path,
    delta_path: &Path,
) -> Result<(), String> {
    let base = load_snapshot(base_path)?;
    let target = load_snapshot(target_path)?;
    let delta = load_delta(delta_path)?;
    if delta.base_snapshot_id != base.snapshot_id || delta.target_snapshot_id != target.snapshot_id
    {
        return Err("delta snapshot identifiers do not match the supplied manifests".into());
    }
    let mut base_by_name = BTreeMap::new();
    for tensor in &base.tensors.0 {
        base_by_name.insert(tensor.name.as_str(), tensor);
    }
    let mut target_by_name = BTreeMap::new();
    for tensor in &target.tensors.0 {
        target_by_name.insert(tensor.name.as_str(), tensor);
    }
    if delta.tensors.0.len() != target.tensors.0.len() {
        return Err("delta tensor set does not match the target manifest".into());
    }

    let mut reused_bytes = 0_u64;
    let mut changed_bytes = 0_u64;
    let mut restored_bytes = 0_u64;
    let mut range_count = 0_usize;
    let mut actual_base_bytes = 0_u64;
    let mut actual_target_bytes = 0_u64;
    let mut base_range_count = 0_usize;
    for tensor in &base.tensors.0 {
        actual_base_bytes = actual_base_bytes
            .checked_add(tensor.byte_length)
            .ok_or_else(|| "base byte total overflow".to_string())?;
        let (_, chunks) = validate_tensor_content(base_path, tensor, delta.assumptions.chunk_size)?;
        base_range_count = base_range_count
            .checked_add(chunks.len())
            .ok_or_else(|| "base range count overflow".to_string())?;
        if base_range_count > MAX_RANGES {
            return Err(format!("base range count exceeds limit of {MAX_RANGES}"));
        }
    }

    for tensor_delta in &delta.tensors.0 {
        range_count = range_count
            .checked_add(tensor_delta.chunks.0.len())
            .ok_or_else(|| "range count overflow".to_string())?;
        if range_count > MAX_RANGES {
            return Err(format!("range count exceeds limit of {MAX_RANGES}"));
        }
        validate_range_partition(tensor_delta, delta.assumptions.chunk_size)?;
        let target_tensor = target_by_name
            .get(tensor_delta.name.as_str())
            .ok_or_else(|| format!("delta tensor {:?} is absent from target", tensor_delta.name))?;
        if tensor_delta.dtype != target_tensor.dtype
            || tensor_delta.shape.0 != target_tensor.shape.0
            || tensor_delta.byte_length != target_tensor.byte_length
            || !tensor_delta
                .sha256
                .eq_ignore_ascii_case(&target_tensor.sha256)
        {
            return Err(format!(
                "delta metadata for tensor {:?} differs from target manifest",
                tensor_delta.name
            ));
        }
        actual_target_bytes = actual_target_bytes
            .checked_add(tensor_delta.byte_length)
            .ok_or_else(|| "target byte total overflow".to_string())?;
        let mut target_hasher = Sha256::new();
        for chunk in &tensor_delta.chunks.0 {
            let (source_path, source_offset) = match chunk.kind {
                ChunkKind::Reused => {
                    let name = chunk
                        .base_tensor
                        .as_deref()
                        .ok_or_else(|| "reused range lacks base tensor".to_string())?;
                    let base_tensor = base_by_name.get(name).ok_or_else(|| {
                        format!("reused range references missing base tensor {name:?}")
                    })?;
                    let offset = chunk
                        .base_offset
                        .ok_or_else(|| "reused range lacks base offset".to_string())?;
                    let end = offset
                        .checked_add(chunk.length)
                        .ok_or_else(|| "base range offset overflow".to_string())?;
                    if end > base_tensor.byte_length {
                        return Err(format!("reused range exceeds base tensor {name:?}"));
                    }
                    let source_path = resolve_file(base_path, &base_tensor.file)?;
                    let source = (source_path, offset);
                    reused_bytes = reused_bytes
                        .checked_add(chunk.length)
                        .ok_or_else(|| "reused byte total overflow".to_string())?;
                    source
                }
                ChunkKind::Changed => {
                    let file = chunk
                        .snapshot_file
                        .as_deref()
                        .ok_or_else(|| "changed range lacks snapshot file".to_string())?;
                    if file != target_tensor.file {
                        return Err(format!(
                            "changed range for {:?} references a different target file",
                            tensor_delta.name
                        ));
                    }
                    let offset = chunk
                        .snapshot_offset
                        .ok_or_else(|| "changed range lacks snapshot offset".to_string())?;
                    if offset != chunk.target_offset {
                        return Err(format!(
                            "changed range for {:?} references a noncanonical target offset",
                            tensor_delta.name
                        ));
                    }
                    let source_path = resolve_file(target_path, file)?;
                    changed_bytes = changed_bytes
                        .checked_add(chunk.length)
                        .ok_or_else(|| "changed byte total overflow".to_string())?;
                    (source_path, offset)
                }
            };
            let actual_hash = hash_range_into(
                &source_path,
                source_offset,
                chunk.length,
                &mut target_hasher,
            )?;
            if actual_hash != chunk.sha256.to_ascii_lowercase() {
                return Err(format!(
                    "tensor {:?} range at {} failed SHA-256 verification",
                    tensor_delta.name, chunk.target_offset
                ));
            }
            restored_bytes = restored_bytes
                .checked_add(chunk.length)
                .ok_or_else(|| "restore byte total overflow".to_string())?;
        }
        if hex(&target_hasher.finalize()) != tensor_delta.sha256.to_ascii_lowercase() {
            return Err(format!(
                "reconstructed tensor {:?} SHA-256 does not match",
                tensor_delta.name
            ));
        }
    }
    let stored_bytes = compressed_bytes(changed_bytes, delta.assumptions.compression_ratio)?;
    let metadata_bytes = 128_u64
        .checked_add(
            (delta.tensors.0.len() as u64)
                .checked_mul(64)
                .ok_or_else(|| "metadata estimate overflow".to_string())?,
        )
        .and_then(|value| value.checked_add((range_count as u64).checked_mul(96)?))
        .ok_or_else(|| "metadata estimate overflow".to_string())?;
    let expected_storage = stored_bytes
        .checked_add(metadata_bytes)
        .ok_or_else(|| "incremental storage estimate overflow".to_string())?;
    if actual_base_bytes != delta.summary.base_bytes
        || actual_target_bytes != delta.summary.target_bytes
        || reused_bytes != delta.summary.reused_bytes
        || changed_bytes != delta.summary.changed_bytes
        || restored_bytes != delta.summary.restore_bytes
        || reused_bytes.checked_add(changed_bytes) != Some(restored_bytes)
        || stored_bytes != delta.summary.stored_bytes
        || stored_bytes != delta.summary.transfer_payload_bytes
        || metadata_bytes != delta.summary.metadata_bytes
        || expected_storage != delta.summary.incremental_storage_bytes
        || expected_storage != delta.summary.transfer_bytes
        || duration_ns(
            expected_storage,
            delta.assumptions.storage_bandwidth_bytes_per_s,
        )? != delta.summary.estimated_storage_ns
        || duration_ns(
            expected_storage,
            delta.assumptions.transfer_bandwidth_bytes_per_s,
        )? != delta.summary.estimated_transfer_ns
        || duration_ns(
            restored_bytes,
            delta.assumptions.restore_bandwidth_bytes_per_s,
        )? != delta.summary.estimated_restore_ns
    {
        return Err("delta summary totals do not match reconstructed ranges".into());
    }
    Ok(())
}
