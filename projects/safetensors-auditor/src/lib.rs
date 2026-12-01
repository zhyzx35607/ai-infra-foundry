use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_header_bytes: u64,
    pub max_tensors: usize,
    pub max_metadata_bytes: usize,
    pub max_name_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 100 * 1024 * 1024,
            max_tensors: 100_000,
            max_metadata_bytes: 16 * 1024 * 1024,
            max_name_bytes: 16 * 1024,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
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
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub file_size: u64,
    pub header_bytes: u64,
    pub metadata: Value,
    pub tensors: Vec<TensorInfo>,
    pub diagnostics: Vec<Diagnostic>,
}

fn fail(code: &'static str, message: impl Into<String>) -> AuditError {
    AuditError(Diagnostic {
        code,
        message: message.into(),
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
    let file_size = source.seek(SeekFrom::End(0))?;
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
    let header: Value =
        serde_json::from_slice(&bytes).map_err(|e| fail("malformed_header", e.to_string()))?;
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
        if end > payload_len {
            return Err(fail(
                "out_of_file_range",
                format!(
                    "tensor {name:?} range {start}..{end} exceeds payload length {payload_len}"
                ),
            ));
        }
        let expected = dtype_size(dtype, elements).ok_or_else(|| {
            fail(
                "unsupported_dtype",
                format!("tensor {name:?} uses unsupported dtype {dtype:?}"),
            )
        })?;
        if end - start != expected {
            return Err(fail(
                "shape_dtype_mismatch",
                format!(
                    "tensor {name:?} range has {} bytes, expected {expected} for dtype and shape",
                    end - start
                ),
            ));
        }
        tensors.push(TensorInfo {
            name: name.clone(),
            dtype: dtype.to_owned(),
            shape: dims,
            start,
            end,
            byte_length: expected,
        });
    }
    tensors.sort_by_key(|t| (t.start, t.end));
    for pair in tensors.windows(2) {
        if pair[1].start < pair[0].end {
            return Err(fail(
                "overlapping_ranges",
                format!(
                    "tensor ranges {:?} and {:?} overlap",
                    pair[0].name, pair[1].name
                ),
            ));
        }
        if pair[1].start != pair[0].end {
            return Err(fail(
                "invalid_offsets",
                format!(
                    "gap between tensor ranges {:?} and {:?}",
                    pair[0].name, pair[1].name
                ),
            ));
        }
    }
    if (tensors.is_empty() && payload_len != 0)
        || tensors.first().is_some_and(|t| t.start != 0)
        || tensors.last().is_some_and(|t| t.end != payload_len)
    {
        return Err(fail(
            "invalid_offsets",
            "tensor ranges do not cover the complete payload",
        ));
    }
    Ok(Report {
        file_size,
        header_bytes,
        metadata,
        tensors,
        diagnostics: Vec::new(),
    })
}
