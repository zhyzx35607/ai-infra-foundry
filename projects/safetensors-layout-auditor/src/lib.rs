use serde::de::{MapAccess, Visitor};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_header_bytes: usize,
    pub max_tensors: usize,
    pub max_rank: usize,
    pub max_dimension: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 16 * 1024 * 1024,
            max_tensors: 100_000,
            max_rank: 64,
            max_dimension: 1 << 40,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: &'static str,
    pub offset: u64,
    pub tensor: Option<String>,
    pub message: String,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub valid: bool,
    pub file_size: u64,
    pub header_bytes: u64,
    pub tensors: usize,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug)]
pub enum AuditError {
    Io(io::Error),
    Invalid(&'static str, u64),
    Limit(&'static str, u64),
}
impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Invalid(code, at) => write!(f, "{code} at byte {at}"),
            Self::Limit(kind, at) => write!(f, "{kind} limit exceeded at byte {at}"),
        }
    }
}
impl std::error::Error for AuditError {}
impl From<io::Error> for AuditError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug)]
struct Tensor {
    name: String,
    start: u64,
    end: u64,
}

struct Header {
    entries: Vec<(String, serde_json::Value)>,
    duplicates: Vec<String>,
}
impl<'de> serde::Deserialize<'de> for Header {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HeaderVisitor;
        impl<'de> Visitor<'de> for HeaderVisitor {
            type Value = Header;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a SafeTensors header object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Header, M::Error> {
                let mut entries = Vec::new();
                let mut seen = BTreeMap::new();
                let mut duplicates = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, serde_json::Value>()? {
                    if seen.insert(key.clone(), ()).is_some() {
                        duplicates.push(key.clone());
                    }
                    entries.push((key, value));
                }
                Ok(Header {
                    entries,
                    duplicates,
                })
            }
        }
        deserializer.deserialize_map(HeaderVisitor)
    }
}

fn dtype_size(s: &str) -> Option<u64> {
    match s {
        "BOOL" | "I8" | "U8" | "F8_E4M3" | "F8_E4M3FN" | "F8_E5M2" => Some(1),
        "I16" | "U16" | "F16" | "BF16" => Some(2),
        "I32" | "U32" | "F32" => Some(4),
        "I64" | "U64" | "F64" => Some(8),
        _ => None,
    }
}

/// Read exactly one bounded header and then count payload bytes without retaining them.
pub fn audit<R: Read>(mut reader: R, limits: Limits) -> Result<Report, AuditError> {
    let mut prefix = [0u8; 8];
    reader
        .read_exact(&mut prefix)
        .map_err(|_| AuditError::Invalid("TRUNCATED_PREFIX", 0))?;
    let header_len = u64::from_le_bytes(prefix);
    let header_size =
        usize::try_from(header_len).map_err(|_| AuditError::Limit("header bytes", 0))?;
    if header_size > limits.max_header_bytes {
        return Err(AuditError::Limit("header bytes", 0));
    }
    let mut header = vec![0; header_size];
    reader
        .read_exact(&mut header)
        .map_err(|_| AuditError::Invalid("TRUNCATED_HEADER", 8))?;
    let mut deserializer = serde_json::Deserializer::from_slice(&header);
    let parsed = <Header as serde::Deserialize>::deserialize(&mut deserializer)
        .map_err(|_| AuditError::Invalid("INVALID_JSON", 8))?;
    deserializer
        .end()
        .map_err(|_| AuditError::Invalid("INVALID_JSON", 8))?;
    let mut tensors = Vec::new();
    let mut diagnostics = Vec::new();
    for name in &parsed.duplicates {
        diagnostics.push(Diagnostic {
            code: "DUPLICATE_NAME",
            severity: "error",
            offset: 8,
            tensor: Some(name.clone()),
            message: "tensor name occurs more than once".into(),
        });
    }
    for (name, value) in &parsed.entries {
        if name == "__metadata__" {
            continue;
        }
        if tensors.len() >= limits.max_tensors {
            return Err(AuditError::Limit("tensor count", 8));
        }
        let desc = value
            .as_object()
            .ok_or(AuditError::Invalid("INVALID_TENSOR", 8))?;
        let dtype = desc
            .get("dtype")
            .and_then(serde_json::Value::as_str)
            .ok_or(AuditError::Invalid("INVALID_DTYPE", 8))?;
        let size = dtype_size(dtype);
        if size.is_none() {
            diagnostics.push(Diagnostic {
                code: "UNKNOWN_DTYPE",
                severity: "error",
                offset: 8,
                tensor: Some(name.clone()),
                message: format!("unsupported dtype {dtype}"),
            });
        }
        let shape = desc
            .get("shape")
            .and_then(serde_json::Value::as_array)
            .ok_or(AuditError::Invalid("INVALID_SHAPE", 8))?;
        if shape.len() > limits.max_rank {
            return Err(AuditError::Limit("rank", 8));
        }
        let mut elements = 1u64;
        for dim in shape {
            let d = dim
                .as_u64()
                .ok_or(AuditError::Invalid("INVALID_DIMENSION", 8))?;
            if d > limits.max_dimension {
                return Err(AuditError::Limit("dimension", 8));
            }
            elements = elements
                .checked_mul(d)
                .ok_or(AuditError::Invalid("SHAPE_OVERFLOW", 8))?;
        }
        let expected = size.and_then(|s| elements.checked_mul(s));
        if size.is_some() && expected.is_none() {
            diagnostics.push(Diagnostic {
                code: "BYTE_LENGTH_OVERFLOW",
                severity: "error",
                offset: 8,
                tensor: Some(name.clone()),
                message: "shape byte length overflows u64".into(),
            });
        }
        let offsets = desc
            .get("data_offsets")
            .and_then(serde_json::Value::as_array)
            .ok_or(AuditError::Invalid("INVALID_OFFSETS", 8))?;
        if offsets.len() != 2 {
            return Err(AuditError::Invalid("INVALID_OFFSETS", 8));
        }
        let start = offsets[0]
            .as_u64()
            .ok_or(AuditError::Invalid("INVALID_OFFSETS", 8))?;
        let end = offsets[1]
            .as_u64()
            .ok_or(AuditError::Invalid("INVALID_OFFSETS", 8))?;
        if start > end {
            diagnostics.push(Diagnostic {
                code: "REVERSED_OFFSETS",
                severity: "error",
                offset: 8,
                tensor: Some(name.clone()),
                message: "start exceeds end".into(),
            });
        }
        if expected.is_some_and(|n| n != end.saturating_sub(start)) {
            diagnostics.push(Diagnostic {
                code: "BYTE_LENGTH_MISMATCH",
                severity: "error",
                offset: 8,
                tensor: Some(name.clone()),
                message: format!(
                    "expected {} bytes, got {}",
                    expected.unwrap_or(0),
                    end.saturating_sub(start)
                ),
            });
        }
        tensors.push(Tensor {
            name: name.clone(),
            start,
            end,
        });
    }
    tensors.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then(a.end.cmp(&b.end))
            .then(a.name.cmp(&b.name))
    });
    let mut payload_size = 0u64;
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        payload_size = payload_size
            .checked_add(n as u64)
            .ok_or(AuditError::Invalid("FILE_SIZE_OVERFLOW", 0))?;
    }
    for tensor in &tensors {
        if tensor.end > payload_size {
            diagnostics.push(Diagnostic {
                code: "OFFSET_OUT_OF_BOUNDS",
                severity: "error",
                offset: 8u64.saturating_add(header_len).saturating_add(tensor.start),
                tensor: Some(tensor.name.clone()),
                message: "tensor end exceeds payload size".into(),
            });
        }
    }
    let mut cursor = 0;
    for tensor in &tensors {
        if tensor.start > cursor {
            diagnostics.push(Diagnostic {
                code: "PAYLOAD_GAP",
                severity: "warning",
                offset: 8u64.saturating_add(header_len).saturating_add(cursor),
                tensor: Some(tensor.name.clone()),
                message: "unclaimed payload bytes".into(),
            });
        }
        if tensor.start < cursor {
            diagnostics.push(Diagnostic {
                code: "OVERLAPPING_OFFSETS",
                severity: "error",
                offset: 8u64.saturating_add(header_len).saturating_add(tensor.start),
                tensor: Some(tensor.name.clone()),
                message: "tensor overlaps preceding range".into(),
            });
        }
        cursor = cursor.max(tensor.end);
    }
    if cursor < payload_size {
        diagnostics.push(Diagnostic {
            code: "TRAILING_PAYLOAD",
            severity: "warning",
            offset: 8u64.saturating_add(header_len).saturating_add(cursor),
            tensor: None,
            message: "unclaimed trailing payload bytes".into(),
        });
    }
    let file_size = 8u64
        .checked_add(header_len)
        .and_then(|v| v.checked_add(payload_size))
        .ok_or(AuditError::Invalid("FILE_SIZE_OVERFLOW", 0))?;
    let valid = diagnostics.iter().all(|d| d.severity != "error");
    Ok(Report {
        valid,
        file_size,
        header_bytes: header_len,
        tensors: tensors.len(),
        diagnostics,
    })
}
