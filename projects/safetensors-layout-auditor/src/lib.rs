use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::Path,
};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_header_bytes: u64,
    pub max_tensors: usize,
    pub max_metadata_bytes: usize,
    pub max_rank: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 16 * 1024 * 1024,
            max_tensors: 100_000,
            max_metadata_bytes: 1024 * 1024,
            max_rank: 64,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub category: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tensor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub status: String,
    pub file_size: u64,
    pub header_size: u64,
    pub tensor_count: usize,
    pub diagnostics: Vec<Diagnostic>,
}

impl Report {
    pub fn exit_code(&self) -> i32 {
        match self.status.as_str() {
            "valid" => 0,
            "suspicious" => 1,
            _ => 2,
        }
    }
}

#[derive(serde::Deserialize)]
struct Tensor {
    dtype: String,
    shape: Vec<u64>,
    data_offsets: [u64; 2],
}

fn diag(
    category: &str,
    message: impl Into<String>,
    tensor: Option<String>,
    out: &mut Vec<Diagnostic>,
) {
    out.push(Diagnostic {
        category: category.into(),
        message: message.into(),
        tensor,
    });
}

fn dtype_size(dtype: &str) -> Option<u64> {
    match dtype {
        "BOOL" | "U8" | "I8" => Some(1),
        "U16" | "I16" | "F16" | "BF16" => Some(2),
        "U32" | "I32" | "F32" => Some(4),
        "U64" | "I64" | "F64" => Some(8),
        _ => None,
    }
}

pub fn audit_reader<R: Read + io::Seek>(reader: &mut R, limits: &Limits) -> io::Result<Report> {
    let file_size = reader.seek(io::SeekFrom::End(0))?;
    reader.seek(io::SeekFrom::Start(0))?;
    let mut prefix = [0u8; 8];
    if file_size < 8 || reader.read_exact(&mut prefix).is_err() {
        return Ok(fatal(
            file_size,
            0,
            "truncated_prefix",
            "file is shorter than the 8-byte header length",
        ));
    }
    let header_size = u64::from_le_bytes(prefix);
    if header_size > limits.max_header_bytes {
        return Ok(fatal(
            file_size,
            header_size,
            "header_limit",
            "declared header exceeds configured byte limit",
        ));
    }
    let end = match 8u64.checked_add(header_size) {
        Some(v) => v,
        None => {
            return Ok(fatal(
                file_size,
                header_size,
                "header_overflow",
                "header end overflows file offsets",
            ))
        }
    };
    if end > file_size {
        return Ok(fatal(
            file_size,
            header_size,
            "truncated_header",
            "declared header extends beyond end of file",
        ));
    }
    let n = usize::try_from(header_size)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "header cannot fit in memory"))?;
    let mut bytes = vec![0; n];
    reader.read_exact(&mut bytes)?;
    let mut diagnostics = Vec::new();
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            return Ok(fatal_with(
                file_size,
                header_size,
                "invalid_json",
                format!("header JSON is invalid: {e}"),
                diagnostics,
            ))
        }
    };
    let object = match value.as_object() {
        Some(v) => v,
        None => {
            return Ok(fatal(
                file_size,
                header_size,
                "invalid_header",
                "header root must be an object",
            ))
        }
    };
    if let Some(metadata) = object.get("__metadata__") {
        let size = serde_json::to_vec(metadata).map_or(usize::MAX, |b| b.len());
        if !metadata.is_object() {
            diag(
                "invalid_metadata",
                "__metadata__ must be an object",
                None,
                &mut diagnostics,
            );
        }
        if size > limits.max_metadata_bytes {
            return Ok(fatal_with(
                file_size,
                header_size,
                "metadata_limit",
                "metadata exceeds configured byte limit".into(),
                diagnostics,
            ));
        }
    }
    let mut tensors = BTreeMap::new();
    let mut tensor_entries = 0usize;
    for (name, item) in object {
        if name == "__metadata__" {
            continue;
        }
        tensor_entries += 1;
        if tensor_entries > limits.max_tensors {
            return Ok(fatal_with(
                file_size,
                header_size,
                "tensor_limit",
                "tensor count exceeds configured limit".into(),
                diagnostics,
            ));
        }
        let parsed: Tensor = match serde_json::from_value(item.clone()) {
            Ok(t) => t,
            Err(e) => {
                diag(
                    "invalid_tensor",
                    format!("invalid tensor descriptor: {e}"),
                    Some(name.clone()),
                    &mut diagnostics,
                );
                continue;
            }
        };
        tensors.insert(name.clone(), parsed);
    }
    let payload_size = file_size - end;
    let mut spans = Vec::new();
    for (name, tensor) in &tensors {
        let [start, stop] = tensor.data_offsets;
        if start > stop {
            diag(
                "invalid_offsets",
                "offset start exceeds offset end",
                Some(name.clone()),
                &mut diagnostics,
            );
            continue;
        }
        if stop > payload_size {
            diag(
                "out_of_bounds",
                format!("offset end {stop} exceeds payload size {payload_size}"),
                Some(name.clone()),
                &mut diagnostics,
            );
            continue;
        }
        let elements = tensor
            .shape
            .iter()
            .try_fold(1u64, |acc, &d| acc.checked_mul(d));
        let expected = match (elements, dtype_size(&tensor.dtype)) {
            (_, None) => {
                diag(
                    "unknown_dtype",
                    format!("unsupported dtype {}", tensor.dtype),
                    Some(name.clone()),
                    &mut diagnostics,
                );
                None
            }
            (None, _) => {
                diag(
                    "shape_overflow",
                    "shape element count overflows u64",
                    Some(name.clone()),
                    &mut diagnostics,
                );
                None
            }
            (Some(count), Some(size)) => count.checked_mul(size),
        };
        if tensor.shape.len() > limits.max_rank {
            diag(
                "rank_limit",
                format!("rank {} exceeds configured limit", tensor.shape.len()),
                Some(name.clone()),
                &mut diagnostics,
            );
        }
        if let Some(expected) = expected {
            if stop - start != expected {
                diag(
                    "length_mismatch",
                    format!(
                        "span length {} differs from shape/dtype size {expected}",
                        stop - start
                    ),
                    Some(name.clone()),
                    &mut diagnostics,
                );
            }
        }
        if start % 8 != 0 {
            diag(
                "alignment",
                "tensor start offset is not 8-byte aligned",
                Some(name.clone()),
                &mut diagnostics,
            );
        }
        spans.push((start, stop, name.clone()));
    }
    spans.sort_by_key(|s| (s.0, s.1));
    let mut cursor = 0;
    for (start, stop, name) in spans {
        if start < cursor {
            diag(
                "overlap",
                "tensor span overlaps a preceding tensor",
                Some(name),
                &mut diagnostics,
            );
        } else if start > cursor {
            diag(
                "gap",
                format!("unclaimed payload bytes from {cursor} to {start}"),
                Some(name.clone()),
                &mut diagnostics,
            );
        }
        cursor = cursor.max(stop);
    }
    if cursor < payload_size {
        diag(
            "gap",
            format!("unclaimed trailing payload bytes from {cursor} to {payload_size}"),
            None,
            &mut diagnostics,
        );
    }
    let status = classify(&diagnostics);
    Ok(Report {
        schema_version: 1,
        status,
        file_size,
        header_size,
        tensor_count: tensors.len(),
        diagnostics,
    })
}

pub fn audit_path(path: &Path, limits: &Limits) -> io::Result<Report> {
    audit_reader(&mut File::open(path)?, limits)
}
fn classify(d: &[Diagnostic]) -> String {
    const MALFORMED: &[&str] = &[
        "invalid_json",
        "invalid_header",
        "invalid_metadata",
        "invalid_tensor",
        "invalid_offsets",
        "unknown_dtype",
        "out_of_bounds",
        "shape_overflow",
        "length_mismatch",
        "overlap",
        "header_limit",
        "metadata_limit",
        "tensor_limit",
        "rank_limit",
        "truncated_prefix",
        "truncated_header",
        "header_overflow",
    ];
    if d.iter()
        .any(|item| MALFORMED.contains(&item.category.as_str()))
    {
        "malformed"
    } else if d.is_empty() {
        "valid"
    } else {
        "suspicious"
    }
    .into()
}
fn fatal(size: u64, header: u64, category: &str, message: &str) -> Report {
    fatal_with(size, header, category, message.into(), Vec::new())
}
fn fatal_with(
    size: u64,
    header: u64,
    category: &str,
    message: String,
    mut d: Vec<Diagnostic>,
) -> Report {
    diag(category, message, None, &mut d);
    Report {
        schema_version: 1,
        status: "malformed".into(),
        file_size: size,
        header_size: header,
        tensor_count: 0,
        diagnostics: d,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn fixture(header: &str, payload: &[u8]) -> Cursor<Vec<u8>> {
        let mut b = Vec::new();
        b.extend_from_slice(&(header.len() as u64).to_le_bytes());
        b.extend_from_slice(header.as_bytes());
        b.extend_from_slice(payload);
        Cursor::new(b)
    }
    #[test]
    fn accepts_valid_and_finds_overlap_and_truncation() {
        let mut valid = fixture(
            r#"{"a":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}"#,
            &[0; 8],
        );
        assert_eq!(
            audit_reader(&mut valid, &Limits::default()).unwrap().status,
            "valid"
        );
        let mut overlap = fixture(
            r#"{"a":{"dtype":"F32","shape":[2],"data_offsets":[0,8]},"b":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}"#,
            &[0; 8],
        );
        assert!(audit_reader(&mut overlap, &Limits::default())
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.category == "overlap"));
        let mut short = Cursor::new(vec![9, 0, 0, 0, 0, 0, 0, 0, b'{']);
        assert_eq!(
            audit_reader(&mut short, &Limits::default())
                .unwrap()
                .diagnostics[0]
                .category,
            "truncated_header"
        );
    }
}
