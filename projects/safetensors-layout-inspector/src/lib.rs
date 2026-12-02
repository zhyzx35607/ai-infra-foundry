use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_header_bytes: usize,
    pub max_tensors: usize,
    pub max_name_bytes: usize,
    pub max_metadata_bytes: usize,
    pub hash_payloads: bool,
    pub strict: bool,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 16 * 1024 * 1024,
            max_tensors: 100_000,
            max_name_bytes: 4096,
            max_metadata_bytes: 1024 * 1024,
            hash_payloads: false,
            strict: false,
        }
    }
}
#[derive(Debug, Serialize)]
pub struct TensorReport {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub start: u64,
    pub end: u64,
    pub expected_bytes: Option<u64>,
    pub valid: bool,
    pub diagnostics: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub file_size: u64,
    pub header_bytes: u64,
    pub payload_bytes: u64,
    pub valid: bool,
    pub tensors: Vec<TensorReport>,
    pub diagnostics: Vec<String>,
}
#[derive(Debug)]
pub enum InspectError {
    Io(io::Error),
    TruncatedHeader,
    HeaderLimit,
    InvalidHeader(String),
    TooManyTensors,
}
impl std::fmt::Display for InspectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::TruncatedHeader => write!(f, "truncated length prefix or header"),
            Self::HeaderLimit => write!(f, "header byte limit exceeded"),
            Self::InvalidHeader(s) => write!(f, "invalid header: {s}"),
            Self::TooManyTensors => write!(f, "tensor count limit exceeded"),
        }
    }
}
impl std::error::Error for InspectError {}
impl From<io::Error> for InspectError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
fn width(dtype: &str) -> Option<u64> {
    match dtype {
        "BOOL" | "U8" | "I8" | "F8_E4M3" | "F8_E5M2" => Some(1),
        "U16" | "I16" | "F16" | "BF16" => Some(2),
        "U32" | "I32" | "F32" => Some(4),
        "U64" | "I64" | "F64" => Some(8),
        _ => None,
    }
}
fn checked_size(shape: &[u64], w: u64) -> Option<u64> {
    shape.iter().try_fold(w, |a, &b| a.checked_mul(b))
}
pub fn inspect_path(path: impl AsRef<Path>, limits: Limits) -> Result<Report, InspectError> {
    let mut f = File::open(path)?;
    let file_size = f.metadata()?.len();
    inspect_reader(&mut f, file_size, limits)
}
pub fn inspect_reader<R: Read + Seek>(
    r: &mut R,
    file_size: u64,
    limits: Limits,
) -> Result<Report, InspectError> {
    let mut prefix = [0u8; 8];
    if r.read_exact(&mut prefix).is_err() {
        return Err(InspectError::TruncatedHeader);
    }
    let hlen = u64::from_le_bytes(prefix);
    if hlen > limits.max_header_bytes as u64 {
        return Err(InspectError::HeaderLimit);
    }
    if hlen > file_size.saturating_sub(8) {
        return Err(InspectError::TruncatedHeader);
    }
    let mut hb = vec![0; hlen as usize];
    r.read_exact(&mut hb)
        .map_err(|_| InspectError::TruncatedHeader)?;
    let value: serde_json::Value =
        serde_json::from_slice(&hb).map_err(|e| InspectError::InvalidHeader(e.to_string()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| InspectError::InvalidHeader("top level must be an object".into()))?;
    let mut diagnostics = Vec::new();
    let mut tensors = Vec::new();
    let mut ranges = Vec::new();
    let mut metadata_size = 0usize;
    for (name, v) in obj {
        if name == "__metadata__" {
            metadata_size = serde_json::to_vec(v).unwrap_or_default().len();
            continue;
        }
        if tensors.len() >= limits.max_tensors {
            return Err(InspectError::TooManyTensors);
        }
        let mut d = Vec::new();
        if name.len() > limits.max_name_bytes {
            d.push("tensor name exceeds configured limit".into())
        }
        let dtype = v
            .get("dtype")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let shape = v
            .get("shape")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_u64()).collect::<Vec<_>>())
            .unwrap_or_default();
        let offsets = v.get("data_offsets").and_then(|x| x.as_array());
        let (start, end) = if let Some(a) = offsets.filter(|a| a.len() == 2) {
            (
                a[0].as_u64().unwrap_or(u64::MAX),
                a[1].as_u64().unwrap_or(u64::MAX),
            )
        } else {
            d.push("invalid data_offsets".into());
            (u64::MAX, u64::MAX)
        };
        let expected = width(&dtype).and_then(|w| checked_size(&shape, w));
        if width(&dtype).is_none() {
            d.push(format!("unsupported dtype {dtype}"))
        } else if expected.is_none() {
            d.push("shape byte size overflow".into())
        } else if end.checked_sub(start) != expected {
            d.push("range length does not match shape and dtype".into())
        }
        if start > end || end > file_size.saturating_sub(8 + hlen) {
            d.push("tensor range is outside payload bounds".into())
        }
        if start % 8 != 0 && start != end {
            d.push("tensor start is not 8-byte aligned".into())
        }
        ranges.push((start, end, name.clone()));
        tensors.push(TensorReport {
            name: name.clone(),
            dtype,
            shape,
            start,
            end,
            expected_bytes: expected,
            valid: d.is_empty(),
            diagnostics: d,
            sha256: None,
        });
    }
    if metadata_size > limits.max_metadata_bytes {
        diagnostics.push("metadata exceeds configured limit".into())
    }
    ranges.sort_by_key(|x| x.0);
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            diagnostics.push(format!(
                "overlapping tensor ranges: {} and {}",
                pair[0].2, pair[1].2
            ));
            for t in &mut tensors {
                if t.name == pair[0].2 || t.name == pair[1].2 {
                    t.valid = false;
                    t.diagnostics.push("overlaps another tensor range".into())
                }
            }
        }
    }
    let payload_bytes = file_size.saturating_sub(8 + hlen);
    if ranges.iter().map(|r| r.1).max().unwrap_or(0) != payload_bytes {
        diagnostics.push("tensor ranges do not cover the complete payload".into())
    }
    if limits.hash_payloads {
        for t in &mut tensors {
            if t.start <= t.end && t.end <= payload_bytes {
                r.seek(SeekFrom::Start(8 + hlen + t.start))?;
                let mut remaining = t.end - t.start;
                let mut hash = Sha256::new();
                let mut buf = [0u8; 64 * 1024];
                while remaining > 0 {
                    let n = (remaining.min(buf.len() as u64)) as usize;
                    r.read_exact(&mut buf[..n])?;
                    hash.update(&buf[..n]);
                    remaining -= n as u64;
                }
                t.sha256 = Some(format!("{:x}", hash.finalize()));
            }
        }
    }
    let valid = diagnostics.is_empty() && tensors.iter().all(|t| t.valid);
    if limits.strict && !valid { /* report retains structured evidence */ }
    Ok(Report {
        file_size,
        header_bytes: hlen,
        payload_bytes,
        valid,
        tensors,
        diagnostics,
    })
}
