use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read, Seek, SeekFrom};

struct UniqueJson(Value);

impl<'de> serde::Deserialize<'de> for UniqueJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JsonVisitor;
        impl<'de> serde::de::Visitor<'de> for JsonVisitor {
            type Value = UniqueJson;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("JSON without duplicate object keys")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Bool(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::from(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::from(v)))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::from(v)))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::from(v)))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::from(v)))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                self.visit_unit()
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<UniqueJson>()? {
                    values.push(value.0);
                }
                Ok(UniqueJson(Value::Array(values)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.contains_key(&key) {
                        return Err(serde::de::Error::custom("duplicate object key"));
                    }
                    values.insert(key, map.next_value::<UniqueJson>()?.0);
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(JsonVisitor)
    }
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_header_bytes: u64,
    pub max_tensors: usize,
    pub max_dimensions: usize,
    pub max_metadata_bytes: usize,
    pub max_name_bytes: usize,
    /// Maximum bytes read for one checksum chunk.
    pub checksum_chunk_bytes: usize,
    /// Compute a streaming FNV-1a checksum for each tensor payload.
    pub checksums: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: u64::MAX,
            max_header_bytes: 100 * 1024 * 1024,
            max_tensors: 100_000,
            max_dimensions: 64,
            max_metadata_bytes: 16 * 1024 * 1024,
            max_name_bytes: 16 * 1024,
            checksum_chunk_bytes: 64 * 1024,
            checksums: false,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<(u64, u64)>,
}

#[derive(Debug)]
pub struct AuditError(pub Diagnostic);

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0.code, self.0.message)
    }
}
impl std::error::Error for AuditError {}
impl From<io::Error> for AuditError {
    fn from(e: io::Error) -> Self {
        Self(Diagnostic {
            code: "io_error",
            message: e.to_string(),
            offset: None,
            range: None,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct TensorInfo {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub start: u64,
    pub end: u64,
    pub byte_length: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum_fnv1a64: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub file_size: u64,
    pub header_bytes: u64,
    pub payload_bytes: u64,
    pub dtype_totals: BTreeMap<String, usize>,
    pub estimated_payload_bytes: u64,
    pub metadata: Value,
    pub tensors: Vec<TensorInfo>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
pub struct ShardReport {
    pub shards: Vec<ShardInventory>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, serde::Deserialize)]
struct ShardIndex {
    weight_map: BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
pub struct ShardInventory {
    pub path: String,
    pub report: Report,
}

fn fail(code: &'static str, message: impl Into<String>) -> AuditError {
    AuditError(Diagnostic {
        code,
        message: message.into(),
        offset: None,
        range: None,
    })
}

fn dtype_size(dtype: &str, elements: u64) -> Option<u64> {
    let bits = match dtype {
        "BOOL" | "U8" | "I8" => 8,
        "F8_E4M3" | "F8_E5M2" => 8,
        "F16" | "BF16" | "I16" | "U16" => 16,
        "F32" | "I32" | "U32" => 32,
        "F64" | "I64" | "U64" => 64,
        _ => return None,
    };
    elements.checked_mul(bits).map(|n| n.div_ceil(8))
}

/// Parses the bounded safetensors header and validates ranges without reading payload bytes.
pub fn inspect<R: Read + Seek>(mut source: R, limits: &Limits) -> Result<Report, AuditError> {
    if limits.checksum_chunk_bytes == 0 {
        return Err(fail(
            "invalid_limit",
            "checksum chunk size must be non-zero",
        ));
    }
    let file_size = source.seek(SeekFrom::End(0))?;
    if file_size > limits.max_file_bytes {
        return Err(fail(
            "file_limit",
            format!(
                "file size {file_size} exceeds limit {}",
                limits.max_file_bytes
            ),
        ));
    }
    source.seek(SeekFrom::Start(0))?;
    if file_size < 8 {
        return Err(fail(
            "truncated_header_length",
            "file is shorter than the 8-byte header length",
        ));
    }
    let mut length = [0u8; 8];
    source.read_exact(&mut length)?;
    let header_bytes = u64::from_le_bytes(length);
    if header_bytes > limits.max_header_bytes {
        return Err(fail(
            "header_limit",
            format!(
                "header length {header_bytes} exceeds limit {}",
                limits.max_header_bytes
            ),
        ));
    }
    if header_bytes % 8 != 0 {
        return Err(fail(
            "invalid_header_alignment",
            format!("header length {header_bytes} is not aligned to 8 bytes"),
        ));
    }
    if header_bytes > file_size - 8 {
        return Err(fail(
            "truncated_header",
            format!(
                "header length {header_bytes} exceeds available {} bytes",
                file_size - 8
            ),
        ));
    }
    let header_len = usize::try_from(header_bytes)
        .map_err(|_| fail("header_limit", "header length does not fit address space"))?;
    let mut bytes = vec![0; header_len];
    source.read_exact(&mut bytes)?;
    let header: Value = serde_json::from_slice::<UniqueJson>(&bytes)
        .map(|v| v.0)
        .map_err(|e| {
            let code = if e.is_eof() {
                "truncated_json"
            } else if e.to_string().contains("duplicate object key") {
                "duplicate_name"
            } else {
                "malformed_header"
            };
            fail(code, e.to_string())
        })?;
    let object = header
        .as_object()
        .ok_or_else(|| fail("malformed_header", "header must be a JSON object"))?;
    let payload_len = file_size - 8 - header_bytes;
    let metadata = object.get("__metadata__").cloned().unwrap_or(Value::Null);
    if let Some(meta) = object.get("__metadata__") {
        if !meta.is_object() {
            return Err(fail("malformed_metadata", "__metadata__ must be an object"));
        }
        if meta
            .as_object()
            .expect("metadata object checked")
            .iter()
            .any(|(key, value)| key.is_empty() || !value.is_string())
        {
            return Err(fail(
                "malformed_metadata",
                "metadata keys must be non-empty and values must be strings",
            ));
        }
        if serde_json::to_vec(meta)
            .map_err(|e| fail("malformed_metadata", e.to_string()))?
            .len()
            > limits.max_metadata_bytes
        {
            return Err(fail(
                "metadata_limit",
                "metadata exceeds configured byte limit",
            ));
        }
    }
    let mut tensors = Vec::with_capacity(object.len().min(limits.max_tensors));
    let mut diagnostics = Vec::new();
    if object
        .len()
        .saturating_sub(usize::from(object.contains_key("__metadata__")))
        > limits.max_tensors
    {
        return Err(fail(
            "tensor_count_limit",
            format!("tensor count exceeds limit {}", limits.max_tensors),
        ));
    }
    let mut names = HashSet::new();
    for (name, value) in object {
        if name == "__metadata__" {
            continue;
        }
        if tensors.len() >= limits.max_tensors {
            return Err(fail(
                "tensor_count_limit",
                format!("tensor count exceeds limit {}", limits.max_tensors),
            ));
        }
        if name.len() > limits.max_name_bytes {
            return Err(fail(
                "name_limit",
                format!("tensor name length exceeds limit {}", limits.max_name_bytes),
            ));
        }
        if name.is_empty() || !names.insert(name) {
            return Err(fail("invalid_name", "tensor name is empty or duplicated"));
        }
        let entry = value.as_object().ok_or_else(|| {
            fail(
                "malformed_tensor",
                format!("tensor {name:?} must be an object"),
            )
        })?;
        if entry.len() != 3
            || !entry.contains_key("dtype")
            || !entry.contains_key("shape")
            || !entry.contains_key("data_offsets")
        {
            return Err(fail(
                "malformed_tensor",
                format!("tensor {name:?} must contain exactly dtype, shape, and data_offsets"),
            ));
        }
        let dtype = entry.get("dtype").and_then(Value::as_str).ok_or_else(|| {
            fail(
                "malformed_tensor",
                format!("tensor {name:?} has no string dtype"),
            )
        })?;
        let shape = entry
            .get("shape")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                fail(
                    "malformed_tensor",
                    format!("tensor {name:?} has no shape array"),
                )
            })?;
        let mut dims = Vec::with_capacity(shape.len());
        if shape.len() > limits.max_dimensions {
            return Err(fail(
                "dimension_count_limit",
                format!(
                    "tensor {name:?} has {} dimensions, limit is {}",
                    shape.len(),
                    limits.max_dimensions
                ),
            ));
        }
        let mut elements = 1u64;
        for dim in shape {
            let d = dim.as_u64().ok_or_else(|| {
                fail(
                    "invalid_shape",
                    format!("tensor {name:?} has a negative or non-integer dimension"),
                )
            })?;
            elements = elements.checked_mul(d).ok_or_else(|| {
                fail(
                    "size_overflow",
                    format!("tensor {name:?} element count overflows u64"),
                )
            })?;
            dims.push(d);
        }
        let start = entry
            .get("data_offsets")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 2)
            .ok_or_else(|| {
                fail(
                    "invalid_offsets",
                    format!("tensor {name:?} data_offsets must contain two integers"),
                )
            })?;
        let start = start[0].as_u64().ok_or_else(|| {
            fail(
                "invalid_offsets",
                format!("tensor {name:?} start offset is invalid"),
            )
        })?;
        let end = entry["data_offsets"][1].as_u64().ok_or_else(|| {
            fail(
                "invalid_offsets",
                format!("tensor {name:?} end offset is invalid"),
            )
        })?;
        if end < start {
            return Err(fail(
                "invalid_offsets",
                format!("tensor {name:?} end precedes start"),
            ));
        }
        let expected = dtype_size(dtype, elements).ok_or_else(|| {
            fail(
                "unsupported_dtype",
                format!("tensor {name:?} uses unsupported dtype {dtype:?}"),
            )
        })?;
        if end > payload_len {
            diagnostics.push(Diagnostic {
                code: "out_of_file_range",
                message: format!("tensor {name:?} range {start}..{end} exceeds available payload length {payload_len} (truncated payload)"),
                offset: Some(start),
                range: Some((start, end)),
            });
        }
        if end - start != expected {
            diagnostics.push(Diagnostic {
                code: "shape_dtype_mismatch",
                message: format!(
                    "tensor {name:?} range has {} bytes, expected {expected} for dtype and shape",
                    end - start
                ),
                offset: Some(start),
                range: Some((start, end)),
            });
        }
        tensors.push(TensorInfo {
            name: name.clone(),
            dtype: dtype.to_owned(),
            shape: dims,
            start,
            end,
            byte_length: expected,
            checksum_fnv1a64: None,
        });
    }
    tensors.sort_by_key(|t| (t.start, t.end, t.name.clone()));
    let mut covered_until = 0u64;
    for pair in tensors.windows(2) {
        if pair[1].start < pair[0].end {
            diagnostics.push(Diagnostic {
                code: "overlapping_ranges",
                message: format!(
                    "tensor ranges {:?} and {:?} overlap",
                    pair[0].name, pair[1].name
                ),
                offset: Some(pair[1].start),
                range: Some((pair[1].start, pair[0].end.min(pair[1].end))),
            });
        }
    }
    for tensor in &tensors {
        if tensor.start > covered_until {
            diagnostics.push(Diagnostic {
                code: "uncovered_payload",
                message: format!(
                    "uncovered payload bytes {}..{} before tensor {:?}",
                    covered_until, tensor.start, tensor.name
                ),
                offset: Some(covered_until),
                range: Some((covered_until, tensor.start)),
            });
        }
        covered_until = covered_until.max(tensor.end);
    }
    if covered_until < payload_len {
        diagnostics.push(Diagnostic {
            code: "unexpected_trailing_bytes",
            message: format!(
                "payload bytes {}..{} are not covered by tensors",
                covered_until, payload_len
            ),
            offset: Some(covered_until),
            range: Some((covered_until, payload_len)),
        });
    }
    if limits.checksums {
        let mut chunk = vec![0u8; limits.checksum_chunk_bytes];
        for tensor in &mut tensors {
            if tensor.end > payload_len || tensor.end - tensor.start != tensor.byte_length {
                continue;
            }
            source.seek(SeekFrom::Start(8 + header_bytes + tensor.start))?;
            let mut remaining = tensor.byte_length;
            let mut hash = 0xcbf29ce484222325u64;
            while remaining > 0 {
                let take = remaining.min(chunk.len() as u64) as usize;
                source.read_exact(&mut chunk[..take])?;
                for byte in &chunk[..take] {
                    hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
                }
                remaining -= take as u64;
            }
            tensor.checksum_fnv1a64 = Some(format!("{hash:016x}"));
        }
    }
    let mut dtype_totals = BTreeMap::new();
    let mut estimated_payload_bytes = 0u64;
    for tensor in &tensors {
        *dtype_totals.entry(tensor.dtype.clone()).or_insert(0) += 1;
        estimated_payload_bytes = estimated_payload_bytes
            .checked_add(tensor.byte_length)
            .ok_or_else(|| fail("size_overflow", "aggregate tensor byte size overflows u64"))?;
    }
    Ok(Report {
        file_size,
        header_bytes,
        payload_bytes: payload_len,
        dtype_totals,
        estimated_payload_bytes,
        metadata,
        tensors,
        diagnostics,
    })
}

/// Inspects each shard in path order and checks that tensor names are unique across shards.
/// Metadata consistency is checked for every repeated name so duplicate diagnostics explain
/// whether the conflicting entries also disagree structurally.
pub fn inspect_shards<I, P>(paths: I, limits: &Limits) -> Result<ShardReport, AuditError>
where
    I: IntoIterator<Item = P>,
    P: AsRef<std::path::Path>,
{
    let mut ordered: Vec<_> = paths
        .into_iter()
        .map(|p| p.as_ref().to_path_buf())
        .collect();
    ordered.sort();
    let mut shards = Vec::with_capacity(ordered.len());
    for path in ordered {
        let file = std::fs::File::open(&path).map_err(AuditError::from)?;
        let report = inspect(file, limits)?;
        shards.push(ShardInventory {
            path: path.display().to_string(),
            report,
        });
    }
    let mut first: BTreeMap<String, (String, String, Vec<u64>)> = BTreeMap::new();
    let mut diagnostics = Vec::new();
    for shard in &shards {
        for tensor in &shard.report.tensors {
            if let Some((origin, dtype, shape)) = first.get(&tensor.name) {
                diagnostics.push(Diagnostic {
                    code: "duplicate_shard_tensor",
                    message: if dtype == &tensor.dtype && shape == &tensor.shape {
                        format!(
                            "tensor {:?} appears in shards {:?} and {:?}",
                            tensor.name, origin, shard.path
                        )
                    } else {
                        format!(
                            "tensor {:?} has inconsistent metadata in shards {:?} and {:?}",
                            tensor.name, origin, shard.path
                        )
                    },
                    offset: None,
                    range: None,
                });
            } else {
                first.insert(
                    tensor.name.clone(),
                    (
                        shard.path.clone(),
                        tensor.dtype.clone(),
                        tensor.shape.clone(),
                    ),
                );
            }
        }
    }
    Ok(ShardReport {
        shards,
        diagnostics,
    })
}

/// Validates an index JSON file against inspected shard paths.
pub fn inspect_index<P, I, Q>(
    index_path: P,
    shard_paths: I,
    limits: &Limits,
) -> Result<ShardReport, AuditError>
where
    P: AsRef<std::path::Path>,
    I: IntoIterator<Item = Q>,
    Q: AsRef<std::path::Path>,
{
    let index_bytes = std::fs::read(index_path).map_err(AuditError::from)?;
    if index_bytes.len() > limits.max_metadata_bytes {
        return Err(fail(
            "metadata_limit",
            "shard index exceeds configured byte limit",
        ));
    }
    let index: ShardIndex =
        serde_json::from_slice(&index_bytes).map_err(|e| fail("malformed_index", e.to_string()))?;
    let paths: Vec<std::path::PathBuf> = shard_paths
        .into_iter()
        .map(|path| path.as_ref().to_path_buf())
        .collect();
    let mut report = inspect_shards(&paths, limits)?;
    let available: HashSet<String> = paths
        .iter()
        .filter_map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .collect();
    let mut actual = BTreeMap::<String, Vec<String>>::new();
    for shard in &report.shards {
        let shard_name = std::path::Path::new(&shard.path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        for tensor in &shard.report.tensors {
            actual
                .entry(tensor.name.clone())
                .or_default()
                .push(shard_name.clone());
        }
    }
    for (tensor, shard_name) in &index.weight_map {
        if !available.contains(shard_name) {
            report.diagnostics.push(Diagnostic {
                code: "missing_shard",
                message: format!("index assigns tensor {tensor:?} to missing shard {shard_name:?}"),
                offset: None,
                range: None,
            });
        }
        match actual.get(tensor) {
            None => report.diagnostics.push(Diagnostic {
                code: "missing_index_tensor",
                message: format!("indexed tensor {tensor:?} is absent from inspected shards"),
                offset: None,
                range: None,
            }),
            Some(owners) if !owners.iter().any(|owner| owner == shard_name) => {
                report.diagnostics.push(Diagnostic {
                    code: "index_ownership_mismatch",
                    message: format!(
                        "tensor {tensor:?} is indexed in {shard_name:?} but found in {owners:?}"
                    ),
                    offset: None,
                    range: None,
                })
            }
            Some(_) => {}
        }
    }
    for (tensor, owners) in actual {
        if !index.weight_map.contains_key(&tensor) {
            report.diagnostics.push(Diagnostic {
                code: "unindexed_tensor",
                message: format!("tensor {tensor:?} in shards {owners:?} is absent from index"),
                offset: None,
                range: None,
            });
        }
    }
    Ok(report)
}
