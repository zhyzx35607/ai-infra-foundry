use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read, Seek},
    path::Path,
};

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_header_bytes: u64,
    pub max_tensors: usize,
    pub max_metadata_bytes: usize,
    pub max_rank: usize,
    pub max_nesting: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 16 * 1024 * 1024,
            max_tensors: 100_000,
            max_metadata_bytes: 1024 * 1024,
            max_rank: 64,
            max_nesting: 8,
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
pub struct TensorLayout {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub offset_start: u64,
    pub offset_end: u64,
    pub expected_bytes: Option<u64>,
    pub span_bytes: u64,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub status: String,
    pub file_size: u64,
    pub header_size: u64,
    pub payload_size: u64,
    pub tensor_count: usize,
    pub accounted_bytes: u64,
    pub unclaimed_bytes: u64,
    pub tensors: Vec<TensorLayout>,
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

struct Header(serde_json::Map<String, serde_json::Value>);

impl<'de> serde::Deserialize<'de> for Header {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HeaderVisitor;

        impl<'de> serde::de::Visitor<'de> for HeaderVisitor {
            type Value = Header;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a header object with unique names")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = serde_json::Map::new();
                let mut names = BTreeSet::new();
                while let Some(name) = map.next_key::<String>()? {
                    if !names.insert(name.clone()) {
                        return Err(serde::de::Error::custom(format!("duplicate name {name:?}")));
                    }
                    values.insert(name, map.next_value()?);
                }
                Ok(Header(values))
            }
        }

        deserializer.deserialize_map(HeaderVisitor)
    }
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
        "F8_E4M3" | "F8_E5M2" | "F8_E8M0" => Some(1),
        _ => None,
    }
}

fn nesting_depth(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Array(items) => 1 + items.iter().map(nesting_depth).max().unwrap_or(0),
        serde_json::Value::Object(items) => {
            1 + items.values().map(nesting_depth).max().unwrap_or(0)
        }
        _ => 0,
    }
}

pub fn audit_reader<R: Read + Seek>(reader: &mut R, limits: &Limits) -> io::Result<Report> {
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
    let header_end = match 8u64.checked_add(header_size) {
        Some(end) => end,
        None => {
            return Ok(fatal(
                file_size,
                header_size,
                "header_overflow",
                "header end overflows file offsets",
            ))
        }
    };
    if header_end > file_size {
        return Ok(fatal(
            file_size,
            header_size,
            "truncated_header",
            "declared header extends beyond end of file",
        ));
    }
    let header_len = usize::try_from(header_size)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "header cannot fit in memory"))?;
    let mut bytes = vec![0; header_len];
    reader.read_exact(&mut bytes)?;
    let header: Header = match serde_json::from_slice(&bytes) {
        Ok(header) => header,
        Err(error) => {
            let error_message = error.to_string();
            let category = if error_message.contains("duplicate name") {
                "duplicate_name"
            } else {
                "invalid_json"
            };
            return Ok(fatal_with(
                file_size,
                header_size,
                category,
                format!("header JSON is invalid: {error_message}"),
                Vec::new(),
            ));
        }
    };
    let value = serde_json::Value::Object(header.0);
    if nesting_depth(&value) > limits.max_nesting {
        return Ok(fatal(
            file_size,
            header_size,
            "nesting_limit",
            "header nesting exceeds configured limit",
        ));
    }
    let Some(object) = value.as_object() else {
        return Ok(fatal(
            file_size,
            header_size,
            "invalid_header",
            "header root must be an object",
        ));
    };
    let mut diagnostics = Vec::new();
    if let Some(metadata) = object.get("__metadata__") {
        let metadata_bytes = serde_json::to_vec(metadata).map_or(usize::MAX, |value| value.len());
        if !metadata.is_object() {
            diag(
                "invalid_metadata",
                "__metadata__ must be an object",
                None,
                &mut diagnostics,
            );
        }
        if metadata_bytes > limits.max_metadata_bytes {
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
    let mut tensor_count = 0usize;
    for (name, item) in object
        .iter()
        .filter(|(name, _)| name.as_str() != "__metadata__")
    {
        tensor_count += 1;
        if tensor_count > limits.max_tensors {
            return Ok(fatal_with(
                file_size,
                header_size,
                "tensor_limit",
                "tensor count exceeds configured limit".into(),
                diagnostics,
            ));
        }
        match serde_json::from_value::<Tensor>(item.clone()) {
            Ok(tensor) => {
                tensors.insert(name.clone(), tensor);
            }
            Err(error) => diag(
                "invalid_tensor",
                format!("invalid tensor descriptor: {error}"),
                Some(name.clone()),
                &mut diagnostics,
            ),
        }
    }

    let payload_size = file_size - header_end;
    let mut layouts = Vec::new();
    for (name, tensor) in tensors {
        let mut tensor_diagnostics = Vec::new();
        let [start, stop] = tensor.data_offsets;
        let span_bytes = stop.saturating_sub(start);
        if start > stop {
            add_tensor_diag(
                "invalid_offsets",
                "offset start exceeds offset end",
                &name,
                &mut diagnostics,
                &mut tensor_diagnostics,
            );
        }
        if stop > payload_size {
            add_tensor_diag(
                "out_of_bounds",
                format!("offset end {stop} exceeds payload size {payload_size}"),
                &name,
                &mut diagnostics,
                &mut tensor_diagnostics,
            );
        }
        if tensor.shape.len() > limits.max_rank {
            add_tensor_diag(
                "rank_limit",
                format!("rank {} exceeds configured limit", tensor.shape.len()),
                &name,
                &mut diagnostics,
                &mut tensor_diagnostics,
            );
        }
        let element_count = tensor
            .shape
            .iter()
            .try_fold(1u64, |acc, &dim| acc.checked_mul(dim));
        let expected_bytes = match (element_count, dtype_size(&tensor.dtype)) {
            (_, None) => {
                add_tensor_diag(
                    "unknown_dtype",
                    format!("unsupported dtype {}", tensor.dtype),
                    &name,
                    &mut diagnostics,
                    &mut tensor_diagnostics,
                );
                None
            }
            (None, _) => {
                add_tensor_diag(
                    "shape_overflow",
                    "shape element count overflows u64",
                    &name,
                    &mut diagnostics,
                    &mut tensor_diagnostics,
                );
                None
            }
            (Some(count), Some(size)) => match count.checked_mul(size) {
                Some(bytes) => Some(bytes),
                None => {
                    add_tensor_diag(
                        "shape_overflow",
                        "tensor byte size overflows u64",
                        &name,
                        &mut diagnostics,
                        &mut tensor_diagnostics,
                    );
                    None
                }
            },
        };
        if let Some(expected) = expected_bytes {
            if start <= stop && span_bytes != expected {
                add_tensor_diag(
                    "length_mismatch",
                    format!("span length {span_bytes} differs from shape/dtype size {expected}"),
                    &name,
                    &mut diagnostics,
                    &mut tensor_diagnostics,
                );
            }
        }
        if start % 8 != 0 {
            add_tensor_diag(
                "alignment",
                "tensor start offset is not 8-byte aligned",
                &name,
                &mut diagnostics,
                &mut tensor_diagnostics,
            );
        }
        layouts.push(TensorLayout {
            name,
            dtype: tensor.dtype,
            shape: tensor.shape,
            offset_start: start,
            offset_end: stop,
            expected_bytes,
            span_bytes,
            diagnostics: tensor_diagnostics,
        });
    }

    let mut spans: Vec<_> = layouts
        .iter()
        .filter(|item| item.offset_start <= item.offset_end && item.offset_end <= payload_size)
        .map(|item| (item.offset_start, item.offset_end, item.name.clone()))
        .collect();
    spans.sort_by_key(|span| (span.0, span.1));
    let mut cursor = 0u64;
    let mut accounted_bytes = 0u64;
    for (start, stop, name) in spans {
        if start == stop {
            continue;
        }
        if start < cursor {
            let message = "tensor span overlaps a preceding tensor";
            diag("overlap", message, Some(name.clone()), &mut diagnostics);
            if let Some(layout) = layouts.iter_mut().find(|layout| layout.name == name) {
                layout.diagnostics.push("overlap".into());
            }
        } else if start > cursor {
            diag(
                "gap",
                format!("unclaimed payload bytes from {cursor} to {start}"),
                Some(name.clone()),
                &mut diagnostics,
            );
        }
        let newly_accounted = stop.saturating_sub(cursor.max(start));
        accounted_bytes = accounted_bytes.saturating_add(newly_accounted);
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
        payload_size,
        tensor_count: layouts.len(),
        accounted_bytes,
        unclaimed_bytes: payload_size.saturating_sub(accounted_bytes),
        tensors: layouts,
        diagnostics,
    })
}

fn add_tensor_diag(
    category: &str,
    message: impl Into<String>,
    name: &str,
    all: &mut Vec<Diagnostic>,
    own: &mut Vec<String>,
) {
    diag(category, message, Some(name.to_owned()), all);
    own.push(category.to_owned());
}

pub fn audit_path(path: &Path, limits: &Limits) -> io::Result<Report> {
    audit_reader(&mut File::open(path)?, limits)
}

fn classify(diagnostics: &[Diagnostic]) -> String {
    const MALFORMED: &[&str] = &[
        "invalid_json",
        "duplicate_name",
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
        "nesting_limit",
        "truncated_prefix",
        "truncated_header",
        "header_overflow",
    ];
    if diagnostics
        .iter()
        .any(|item| MALFORMED.contains(&item.category.as_str()))
    {
        "malformed".into()
    } else if diagnostics.is_empty() {
        "valid".into()
    } else {
        "suspicious".into()
    }
}

fn fatal(size: u64, header: u64, category: &str, message: &str) -> Report {
    fatal_with(size, header, category, message.into(), Vec::new())
}

fn fatal_with(
    size: u64,
    header: u64,
    category: &str,
    message: String,
    mut diagnostics: Vec<Diagnostic>,
) -> Report {
    diag(category, message, None, &mut diagnostics);
    Report {
        schema_version: 1,
        status: "malformed".into(),
        file_size: size,
        header_size: header,
        payload_size: size.saturating_sub(8u64.saturating_add(header)),
        tensor_count: 0,
        accounted_bytes: 0,
        unclaimed_bytes: 0,
        tensors: Vec::new(),
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn fixture(header: &str, payload: &[u8]) -> Cursor<Vec<u8>> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(payload);
        Cursor::new(bytes)
    }

    #[test]
    fn audits_valid_layout_and_reports_overflow_overlap_and_truncation() {
        let mut valid = fixture(
            r#"{"w":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}"#,
            &[0; 8],
        );
        let report = audit_reader(&mut valid, &Limits::default()).unwrap();
        assert_eq!(report.status, "valid");
        assert_eq!(report.accounted_bytes, 8);
        assert_eq!(report.tensors[0].expected_bytes, Some(8));

        let mut overlap = fixture(
            r#"{"a":{"dtype":"F32","shape":[2],"data_offsets":[0,8]},"b":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}"#,
            &[0; 8],
        );
        assert!(audit_reader(&mut overlap, &Limits::default())
            .unwrap()
            .diagnostics
            .iter()
            .any(|item| item.category == "overlap"));

        let mut overflow = fixture(
            r#"{"w":{"dtype":"F64","shape":[18446744073709551615,2],"data_offsets":[0,8]}}"#,
            &[0; 8],
        );
        assert!(audit_reader(&mut overflow, &Limits::default())
            .unwrap()
            .diagnostics
            .iter()
            .any(|item| item.category == "shape_overflow"));

        let mut duplicate = fixture(
            r#"{"w":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"w":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}"#,
            &[0; 2],
        );
        assert_eq!(
            audit_reader(&mut duplicate, &Limits::default())
                .unwrap()
                .diagnostics[0]
                .category,
            "duplicate_name"
        );

        let mut short = Cursor::new(vec![64, 0, 0, 0, 0, 0, 0, 0, b'{', b'}']);
        assert_eq!(
            audit_reader(&mut short, &Limits::default())
                .unwrap()
                .diagnostics[0]
                .category,
            "truncated_header"
        );
    }

    #[test]
    fn enforces_byte_nesting_tensor_and_truncation_limits() {
        let mut oversized = fixture("{}", &[]);
        let limits = Limits {
            max_header_bytes: 1,
            ..Limits::default()
        };
        assert_eq!(
            audit_reader(&mut oversized, &limits).unwrap().diagnostics[0].category,
            "header_limit"
        );

        let mut nested = fixture(r#"{"__metadata__":{"x":{"y":1}}}"#, &[]);
        let limits = Limits {
            max_nesting: 2,
            ..Limits::default()
        };
        assert_eq!(
            audit_reader(&mut nested, &limits).unwrap().diagnostics[0].category,
            "nesting_limit"
        );

        let mut limited = fixture(
            r#"{"a":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"b":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}"#,
            &[0; 2],
        );
        let limits = Limits {
            max_tensors: 1,
            ..Limits::default()
        };
        assert_eq!(
            audit_reader(&mut limited, &limits).unwrap().diagnostics[0].category,
            "tensor_limit"
        );

        let mut truncated_payload = fixture(
            r#"{"a":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}"#,
            &[0; 4],
        );
        assert!(audit_reader(&mut truncated_payload, &Limits::default())
            .unwrap()
            .diagnostics
            .iter()
            .any(|item| item.category == "out_of_bounds"));
    }
}
