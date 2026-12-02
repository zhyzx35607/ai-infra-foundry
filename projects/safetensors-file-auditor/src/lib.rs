use serde::de::{MapAccess, Visitor};
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_header_size: usize,
    pub max_tensors: usize,
    pub max_metadata_entries: usize,
    pub max_metadata_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_size: 100 * 1024 * 1024,
            max_tensors: 100_000,
            max_metadata_entries: 1_000,
            max_metadata_bytes: 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tensor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Tensor {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub start: u64,
    pub end: u64,
    pub expected_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Audit {
    pub header_size: u64,
    pub data_size: u64,
    pub tensors: Vec<Tensor>,
    pub findings: Vec<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_sha256: Option<String>,
}

fn finding(code: &str, message: impl Into<String>, tensor: Option<String>) -> Finding {
    Finding {
        code: code.to_owned(),
        message: message.into(),
        tensor,
    }
}

fn dtype_bytes(dtype: &str) -> Option<u64> {
    match dtype {
        "BOOL" | "I8" | "U8" | "F8_E4M3" | "F8_E5M2" => Some(1),
        "I16" | "U16" | "F16" | "BF16" => Some(2),
        "I32" | "U32" | "F32" => Some(4),
        "I64" | "U64" | "F64" => Some(8),
        _ => None,
    }
}

fn parse_u64(v: &Value) -> Option<u64> {
    v.as_u64()
}

struct HeaderObject {
    entries: HashMap<String, Value>,
    duplicates: Vec<String>,
}

impl<'de> Deserialize<'de> for HeaderObject {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HeaderVisitor;
        impl<'de> Visitor<'de> for HeaderVisitor {
            type Value = HeaderObject;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = HashMap::new();
                let mut duplicates = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Value>()? {
                    if entries.insert(key.clone(), value).is_some() {
                        duplicates.push(key);
                    }
                }
                Ok(HeaderObject {
                    entries,
                    duplicates,
                })
            }
        }
        deserializer.deserialize_map(HeaderVisitor)
    }
}

pub fn audit<R: Read + Seek>(
    reader: &mut R,
    limits: &Limits,
    hash_data: bool,
) -> io::Result<Audit> {
    let file_len = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    let mut prefix = [0u8; 8];
    reader.read_exact(&mut prefix)?;
    let header_size = u64::from_le_bytes(prefix);
    let mut findings = Vec::new();
    if header_size > limits.max_header_size as u64 {
        return Ok(Audit {
            header_size,
            data_size: file_len.saturating_sub(8),
            tensors: vec![],
            findings: vec![finding(
                "header_too_large",
                format!(
                    "header length {header_size} exceeds configured limit {}",
                    limits.max_header_size
                ),
                None,
            )],
            data_sha256: None,
        });
    }
    let header_end = match 8u64.checked_add(header_size) {
        Some(v) if v <= file_len => v,
        _ => {
            return Ok(Audit {
                header_size,
                data_size: 0,
                tensors: vec![],
                findings: vec![finding(
                    "truncated_header",
                    "declared header extends beyond end of file",
                    None,
                )],
                data_sha256: None,
            })
        }
    };
    let mut bytes = vec![0; header_size as usize];
    reader.read_exact(&mut bytes)?;
    let object: HeaderObject = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            return Ok(Audit {
                header_size,
                data_size: file_len - header_end,
                tensors: vec![],
                findings: vec![finding("malformed_json", e.to_string(), None)],
                data_sha256: None,
            })
        }
    };
    for duplicate in &object.duplicates {
        findings.push(finding(
            "duplicate_name",
            "tensor name is duplicated",
            Some(duplicate.clone()),
        ));
    }
    let mut tensors = Vec::new();
    let mut names = HashSet::new();
    let mut metadata_count = 0;
    let mut metadata_bytes = 0usize;
    let mut ordered_entries: Vec<_> = object.entries.iter().collect();
    ordered_entries.sort_by(|a, b| a.0.cmp(b.0));
    for (name, desc) in ordered_entries {
        if name == "__metadata__" {
            if let Some(meta) = desc.as_object() {
                metadata_count = meta.len();
                for (k, v) in meta {
                    metadata_bytes = metadata_bytes
                        .saturating_add(k.len())
                        .saturating_add(v.as_str().map_or(0, str::len));
                    if !v.is_string() {
                        findings.push(finding(
                            "invalid_metadata",
                            "metadata values must be strings",
                            Some(k.clone()),
                        ));
                    }
                }
            } else {
                findings.push(finding(
                    "invalid_metadata",
                    "__metadata__ must be an object",
                    None,
                ));
            }
            continue;
        }
        if tensors.len() >= limits.max_tensors {
            findings.push(finding(
                "too_many_tensors",
                format!(
                    "tensor count exceeds configured limit {}",
                    limits.max_tensors
                ),
                None,
            ));
            break;
        }
        if name.is_empty() || name.contains('\0') {
            findings.push(finding(
                "invalid_name",
                "tensor name is empty or contains NUL",
                Some(name.clone()),
            ));
        }
        if !names.insert(name.clone()) {
            findings.push(finding(
                "duplicate_name",
                "tensor name is duplicated",
                Some(name.clone()),
            ));
        }
        let Some(desc) = desc.as_object() else {
            findings.push(finding(
                "invalid_tensor",
                "tensor descriptor must be an object",
                Some(name.clone()),
            ));
            continue;
        };
        let dtype = desc.get("dtype").and_then(Value::as_str).unwrap_or("");
        let Some(width) = dtype_bytes(dtype) else {
            findings.push(finding(
                "invalid_dtype",
                format!("unsupported dtype {dtype:?}"),
                Some(name.clone()),
            ));
            continue;
        };
        let shape_value = desc.get("shape").and_then(Value::as_array);
        let mut shape = Vec::new();
        if let Some(dims) = shape_value {
            let mut valid = true;
            for dim in dims {
                if let Some(d) = parse_u64(dim) {
                    shape.push(d);
                } else {
                    valid = false;
                    break;
                }
            }
            if !valid {
                findings.push(finding(
                    "invalid_shape",
                    "shape dimensions must be nonnegative integers",
                    Some(name.clone()),
                ));
                continue;
            }
        } else {
            findings.push(finding(
                "invalid_shape",
                "shape must be an array",
                Some(name.clone()),
            ));
            continue;
        }
        let size = shape.iter().try_fold(width, |acc, d| acc.checked_mul(*d));
        if size.is_none() {
            findings.push(finding(
                "size_overflow",
                "shape-derived byte length overflows u64",
                Some(name.clone()),
            ));
        }
        let offsets = desc.get("data_offsets").and_then(Value::as_array);
        let Some(offsets) = offsets.filter(|a| a.len() == 2) else {
            findings.push(finding(
                "invalid_offsets",
                "data_offsets must contain exactly two integers",
                Some(name.clone()),
            ));
            continue;
        };
        let (Some(start), Some(end)) = (parse_u64(&offsets[0]), parse_u64(&offsets[1])) else {
            findings.push(finding(
                "invalid_offsets",
                "offsets must be nonnegative integers",
                Some(name.clone()),
            ));
            continue;
        };
        if end < start {
            findings.push(finding(
                "invalid_offsets",
                "end offset precedes start offset",
                Some(name.clone()),
            ));
        }
        if end > file_len.saturating_sub(header_end) {
            findings.push(finding(
                "out_of_bounds",
                "tensor offsets exceed data region",
                Some(name.clone()),
            ));
        }
        if let Some(expected) = size {
            if end.checked_sub(start) != Some(expected) {
                findings.push(finding(
                    "size_mismatch",
                    format!("offset span does not match expected {expected} bytes"),
                    Some(name.clone()),
                ));
            }
        }
        tensors.push(Tensor {
            name: name.clone(),
            dtype: dtype.to_owned(),
            shape,
            start,
            end,
            expected_bytes: size,
        });
    }
    if metadata_count > limits.max_metadata_entries || metadata_bytes > limits.max_metadata_bytes {
        findings.push(finding(
            "metadata_limit",
            format!("metadata limits exceeded: {metadata_count} entries, {metadata_bytes} bytes"),
            None,
        ));
    }
    tensors.sort_by(|a, b| (a.start, a.end, &a.name).cmp(&(b.start, b.end, &b.name)));
    let data_size = file_len - header_end;
    let mut cursor = 0u64;
    for tensor in &tensors {
        if tensor.start > cursor {
            findings.push(finding(
                "gap",
                format!("unreferenced data bytes {cursor}..{}", tensor.start),
                None,
            ));
        }
        if tensor.start < cursor {
            findings.push(finding(
                "overlap",
                format!("tensor overlaps prior data through byte {cursor}"),
                Some(tensor.name.clone()),
            ));
        }
        cursor = cursor.max(tensor.end);
    }
    if cursor < data_size {
        findings.push(finding(
            "trailing_bytes",
            format!("unreferenced trailing data bytes {cursor}..{data_size}"),
            None,
        ));
    }
    let data_sha256 = if hash_data {
        use sha2::{Digest, Sha256};
        reader.seek(SeekFrom::Start(header_end))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Some(format!("{:x}", hasher.finalize()))
    } else {
        None
    };
    Ok(Audit {
        header_size,
        data_size,
        tensors,
        findings,
        data_sha256,
    })
}
