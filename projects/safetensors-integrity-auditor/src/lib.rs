use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

struct Header(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Header {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct HeaderVisitor;

        impl<'de> Visitor<'de> for HeaderVisitor {
            type Value = Header;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Header(entries))
            }
        }

        deserializer.deserialize_map(HeaderVisitor)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_header_bytes: usize,
    pub max_tensors: usize,
    pub max_metadata_bytes: usize,
    pub max_nesting: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 100 * 1024 * 1024,
            max_tensors: 1_000_000,
            max_metadata_bytes: 1024 * 1024,
            max_nesting: 64,
        }
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
    pub file: Option<String>,
    pub tensor: Option<String>,
    pub byte_offset: Option<u64>,
    /// Absolute file byte interval `[start, end)` when the finding concerns a range.
    pub byte_range: Option<[u64; 2]>,
}

#[derive(Debug, Serialize)]
pub struct TensorInfo {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub start: u64,
    pub end: u64,
    pub expected_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub file_size: u64,
    pub header_size: Option<u64>,
    pub data_size: Option<u64>,
    pub tensors: Vec<TensorInfo>,
    pub diagnostics: Vec<Diagnostic>,
    pub valid: bool,
}

fn diagnostic(
    code: &'static str,
    message: impl Into<String>,
    file: Option<String>,
    tensor: Option<String>,
    byte_offset: Option<u64>,
) -> Diagnostic {
    Diagnostic {
        code,
        message: message.into(),
        file,
        tensor,
        byte_offset,
        byte_range: None,
    }
}

fn range_diagnostic(
    code: &'static str,
    message: impl Into<String>,
    file: Option<String>,
    tensor: Option<String>,
    byte_offset: Option<u64>,
    byte_range: [u64; 2],
) -> Diagnostic {
    Diagnostic {
        code,
        message: message.into(),
        file,
        tensor,
        byte_offset,
        byte_range: Some(byte_range),
    }
}

fn element_size(dtype: &str) -> Option<u64> {
    match dtype {
        "BOOL" | "I8" | "U8" | "F8_E4M3" | "F8_E4M3FN" | "F8_E5M2" | "F8_E4M3FNUZ"
        | "F8_E5M2FNUZ" | "F8_E8M0" => Some(1),
        "I16" | "U16" | "F16" | "BF16" => Some(2),
        "I32" | "U32" | "F32" => Some(4),
        "I64" | "U64" | "F64" => Some(8),
        _ => None,
    }
}

fn nesting_depth(bytes: &[u8]) -> usize {
    let mut depth: usize = 0;
    let mut maximum: usize = 0;
    let mut quoted = false;
    let mut escaped = false;
    for byte in bytes {
        if quoted {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                quoted = false;
            }
        } else if *byte == b'"' {
            quoted = true;
        } else if *byte == b'{' || *byte == b'[' {
            depth += 1;
            maximum = maximum.max(depth);
        } else if *byte == b'}' || *byte == b']' {
            depth = depth.saturating_sub(1);
        }
    }
    maximum
}

fn skip_string(bytes: &[u8], index: &mut usize) {
    *index += 1;
    let mut escaped = false;
    while *index < bytes.len() {
        let byte = bytes[*index];
        *index += 1;
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            break;
        }
    }
}

fn skip_value(bytes: &[u8], index: &mut usize) {
    if *index >= bytes.len() {
        return;
    }
    if bytes[*index] == b'"' {
        skip_string(bytes, index);
        return;
    }
    if bytes[*index] == b'{' || bytes[*index] == b'[' {
        let mut depth = 0usize;
        let mut quoted = false;
        let mut escaped = false;
        while *index < bytes.len() {
            let byte = bytes[*index];
            *index += 1;
            if quoted {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    quoted = false;
                }
            } else if byte == b'"' {
                quoted = true;
            } else if byte == b'{' || byte == b'[' {
                depth += 1;
            } else if byte == b'}' || byte == b']' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
        }
        return;
    }
    while *index < bytes.len()
        && !bytes[*index].is_ascii_whitespace()
        && bytes[*index] != b','
        && bytes[*index] != b'}'
    {
        *index += 1;
    }
}

fn object_key_offsets(bytes: &[u8]) -> BTreeMap<String, Vec<usize>> {
    let mut offsets = BTreeMap::<String, Vec<usize>>::new();
    let mut index = 0usize;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    if bytes.get(index) != Some(&b'{') {
        return offsets;
    }
    index += 1;
    loop {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b',') {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] == b'}' || bytes[index] != b'"' {
            break;
        }
        let start = index;
        skip_string(bytes, &mut index);
        let Some(key) = bytes
            .get(start..index)
            .and_then(|raw| serde_json::from_slice::<String>(raw).ok())
        else {
            break;
        };
        offsets.entry(key).or_default().push(start);
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if bytes.get(index) != Some(&b':') {
            break;
        }
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        skip_value(bytes, &mut index);
    }
    offsets
}

fn json_error_offset(header: &[u8], line: usize, column: usize) -> u64 {
    let mut offset = 0usize;
    for _ in 1..line {
        let Some(relative) = header[offset..].iter().position(|byte| *byte == b'\n') else {
            break;
        };
        offset = offset.saturating_add(relative).saturating_add(1);
    }
    (8usize
        .saturating_add(offset)
        .saturating_add(column.saturating_sub(1))) as u64
}

pub fn inspect(data: &[u8], file: Option<&str>, limits: Limits) -> Report {
    inspect_sized(data, data.len() as u64, file, limits)
}

/// Inspect a file when `data` contains only its 8-byte prefix and full header.
/// `file_size` is obtained from the input's metadata, so tensor payloads need
/// not be read into memory.
pub fn inspect_sized(data: &[u8], file_size: u64, file: Option<&str>, limits: Limits) -> Report {
    let mut diagnostics = Vec::new();
    let mut tensors = Vec::new();
    let file_name = file.map(str::to_owned);
    if data.len() < 8 {
        diagnostics.push(diagnostic(
            "truncated_prefix",
            "file is shorter than the 8-byte header length prefix",
            file_name,
            None,
            Some(data.len() as u64),
        ));
        return Report {
            file_size,
            header_size: None,
            data_size: None,
            tensors,
            diagnostics,
            valid: false,
        };
    }
    let length = u64::from_le_bytes(data[..8].try_into().expect("fixed prefix"));
    let header_size = usize::try_from(length).ok();
    let Some(header_size) = header_size else {
        diagnostics.push(diagnostic(
            "header_length_overflow",
            "header length does not fit this platform",
            file_name,
            None,
            Some(0),
        ));
        return Report {
            file_size,
            header_size: Some(length),
            data_size: None,
            tensors,
            diagnostics,
            valid: false,
        };
    };
    if header_size > limits.max_header_bytes {
        diagnostics.push(diagnostic(
            "header_too_large",
            format!(
                "header length {header_size} exceeds limit {}",
                limits.max_header_bytes
            ),
            file_name,
            None,
            Some(0),
        ));
        return Report {
            file_size,
            header_size: Some(length),
            data_size: None,
            tensors,
            diagnostics,
            valid: false,
        };
    }
    let Some(header_end) = 8usize.checked_add(header_size) else {
        diagnostics.push(diagnostic(
            "header_length_overflow",
            "header end offset overflows",
            file_name,
            None,
            Some(0),
        ));
        return Report {
            file_size,
            header_size: Some(length),
            data_size: None,
            tensors,
            diagnostics,
            valid: false,
        };
    };
    let Some(header) = data.get(8..header_end) else {
        diagnostics.push(diagnostic(
            "truncated_header",
            "declared header extends beyond end of file",
            file_name,
            None,
            Some(data.len() as u64),
        ));
        return Report {
            file_size,
            header_size: Some(length),
            data_size: None,
            tensors,
            diagnostics,
            valid: false,
        };
    };
    if nesting_depth(header) > limits.max_nesting {
        diagnostics.push(diagnostic(
            "nesting_limit",
            format!("header nesting exceeds limit {}", limits.max_nesting),
            file_name,
            None,
            Some(8),
        ));
        return Report {
            file_size,
            header_size: Some(length),
            data_size: file_size.checked_sub(header_end as u64),
            tensors,
            diagnostics,
            valid: false,
        };
    }
    let parsed: Header = match serde_json::from_slice(header) {
        Ok(value) => value,
        Err(error) => {
            diagnostics.push(diagnostic(
                "invalid_json",
                format!("invalid header JSON: {error}"),
                file_name,
                None,
                Some(json_error_offset(header, error.line(), error.column())),
            ));
            return Report {
                file_size,
                header_size: Some(length),
                data_size: file_size.checked_sub(header_end as u64),
                tensors,
                diagnostics,
                valid: false,
            };
        }
    };
    let Some(data_size) = file_size.checked_sub(header_end as u64) else {
        diagnostics.push(diagnostic(
            "truncated_header",
            "header extends beyond file size",
            file_name,
            None,
            Some(file_size),
        ));
        return Report {
            file_size,
            header_size: Some(length),
            data_size: None,
            tensors,
            diagnostics,
            valid: false,
        };
    };
    let key_offsets = object_key_offsets(header);
    let mut ranges: Vec<(u64, u64, String)> = Vec::new();
    let mut names = BTreeSet::new();
    let mut metadata_seen = false;
    let mut key_occurrences = BTreeMap::<String, usize>::new();
    let mut count = 0usize;
    for (name, raw_value) in parsed.0 {
        let occurrence = key_occurrences.entry(name.clone()).or_default();
        let key_offset = key_offsets
            .get(&name)
            .and_then(|offsets| offsets.get(*occurrence))
            .copied()
            .unwrap_or(0);
        *occurrence += 1;
        let provenance = Some(8 + key_offset as u64);
        if name == "__metadata__" {
            if metadata_seen {
                diagnostics.push(diagnostic(
                    "duplicate_metadata",
                    "header contains more than one __metadata__ entry",
                    file_name.clone(),
                    None,
                    provenance,
                ));
            }
            metadata_seen = true;
            let metadata_bytes = raw_value.get().len();
            if metadata_bytes > limits.max_metadata_bytes {
                diagnostics.push(diagnostic(
                    "metadata_too_large",
                    format!(
                        "metadata is {metadata_bytes} bytes; limit is {}",
                        limits.max_metadata_bytes
                    ),
                    file_name.clone(),
                    None,
                    provenance,
                ));
                continue;
            }
            match serde_json::from_str::<Value>(raw_value.get()) {
                Ok(Value::Object(metadata)) => {
                    if metadata.values().any(|value| !value.is_string()) {
                        diagnostics.push(diagnostic(
                            "invalid_metadata",
                            "metadata values must be strings",
                            file_name.clone(),
                            None,
                            provenance,
                        ));
                    }
                }
                _ => diagnostics.push(diagnostic(
                    "invalid_metadata",
                    "metadata must be an object of string values",
                    file_name.clone(),
                    None,
                    provenance,
                )),
            }
            continue;
        }
        count += 1;
        if count > limits.max_tensors {
            diagnostics.push(diagnostic(
                "tensor_limit",
                format!("tensor count exceeds limit {}", limits.max_tensors),
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
            break;
        }
        if name.is_empty() || name.chars().any(char::is_control) {
            diagnostics.push(diagnostic(
                "invalid_tensor_name",
                "tensor name must be nonempty and contain no control characters",
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
        }
        if !names.insert(name.clone()) {
            diagnostics.push(diagnostic(
                "duplicate_tensor_name",
                "duplicate tensor name",
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
        }
        let value: Value = match serde_json::from_str(raw_value.get()) {
            Ok(value) => value,
            Err(error) => {
                diagnostics.push(diagnostic(
                    "invalid_tensor",
                    format!("invalid tensor descriptor: {error}"),
                    file_name.clone(),
                    Some(name.clone()),
                    provenance,
                ));
                continue;
            }
        };
        let Some(desc) = value.as_object() else {
            diagnostics.push(diagnostic(
                "invalid_tensor",
                "tensor descriptor must be an object",
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
            continue;
        };
        let dtype = desc.get("dtype").and_then(Value::as_str).unwrap_or("");
        let shape_value = desc.get("shape").and_then(Value::as_array);
        let offsets = desc.get("data_offsets").and_then(Value::as_array);
        if dtype.is_empty() || shape_value.is_none() || offsets.is_none_or(|v| v.len() != 2) {
            diagnostics.push(diagnostic(
                "invalid_tensor",
                "tensor requires dtype, shape array, and two data_offsets",
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
            continue;
        }
        let shape: Option<Vec<u64>> = shape_value.unwrap().iter().map(Value::as_u64).collect();
        let Some(shape) = shape else {
            diagnostics.push(diagnostic(
                "invalid_shape",
                "shape dimensions must be nonnegative integers",
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
            continue;
        };
        let Some(size) = element_size(dtype) else {
            diagnostics.push(diagnostic(
                "unknown_dtype",
                format!("unsupported dtype {dtype:?}"),
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
            continue;
        };
        let expected = if shape.contains(&0) {
            Some(0)
        } else {
            shape
                .iter()
                .try_fold(size, |product, dimension| product.checked_mul(*dimension))
        };
        if expected.is_none() {
            diagnostics.push(diagnostic(
                "shape_overflow",
                "shape element count overflows u64",
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
        }
        let start = offsets.unwrap()[0].as_u64();
        let end = offsets.unwrap()[1].as_u64();
        let (Some(start), Some(end)) = (start, end) else {
            diagnostics.push(diagnostic(
                "invalid_offsets",
                "offsets must be nonnegative integers",
                file_name.clone(),
                Some(name.clone()),
                provenance,
            ));
            continue;
        };
        let absolute_range = [
            (header_end as u64).saturating_add(start),
            (header_end as u64).saturating_add(end),
        ];
        if start > end || end > data_size {
            diagnostics.push(range_diagnostic(
                "offset_out_of_bounds",
                format!("range [{start}, {end}) exceeds data region of {data_size} bytes"),
                file_name.clone(),
                Some(name.clone()),
                Some(absolute_range[0]),
                absolute_range,
            ));
        }
        if let Some(expected) = expected {
            if end.saturating_sub(start) != expected {
                diagnostics.push(range_diagnostic(
                    "size_mismatch",
                    format!(
                        "range contains {} bytes but shape and dtype require {expected}",
                        end.saturating_sub(start)
                    ),
                    file_name.clone(),
                    Some(name.clone()),
                    Some(absolute_range[0]),
                    absolute_range,
                ));
            }
        }
        if start <= end && end <= data_size {
            ranges.push((start, end, name.clone()));
        }
        tensors.push(TensorInfo {
            name: name.clone(),
            dtype: dtype.to_owned(),
            shape,
            start,
            end,
            expected_bytes: expected,
        });
    }
    ranges.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut covered = 0u64;
    for (start, end, name) in ranges {
        if start < covered && start != end {
            let overlap_end = end.min(covered);
            let overlap_range = [
                (header_end as u64).saturating_add(start),
                (header_end as u64).saturating_add(overlap_end),
            ];
            diagnostics.push(range_diagnostic(
                "overlap",
                format!("tensor range begins at {start}, before prior coverage ends at {covered}"),
                file_name.clone(),
                Some(name),
                Some(overlap_range[0]),
                overlap_range,
            ));
        } else if start > covered {
            let gap_range = [
                (header_end as u64).saturating_add(covered),
                (header_end as u64).saturating_add(start),
            ];
            diagnostics.push(range_diagnostic(
                "data_gap",
                format!("unclaimed data bytes [{covered}, {start})"),
                file_name.clone(),
                None,
                Some(gap_range[0]),
                gap_range,
            ));
        }
        covered = covered.max(end);
    }
    if covered < data_size {
        let gap_range = [
            (header_end as u64).saturating_add(covered),
            (header_end as u64).saturating_add(data_size),
        ];
        diagnostics.push(range_diagnostic(
            "data_gap",
            format!("unclaimed data bytes [{covered}, {data_size})"),
            file_name.clone(),
            None,
            Some(gap_range[0]),
            gap_range,
        ));
    }
    tensors.sort_by(|a, b| a.name.cmp(&b.name));
    Report {
        file_size,
        header_size: Some(length),
        data_size: Some(data_size),
        valid: diagnostics.is_empty(),
        tensors,
        diagnostics,
    }
}

#[derive(Debug, Serialize)]
pub struct ShardReport {
    pub diagnostics: Vec<Diagnostic>,
    pub mappings: BTreeMap<String, String>,
    pub valid: bool,
}

pub fn inspect_shard_index(
    index: &[u8],
    shards: &BTreeMap<String, BTreeSet<String>>,
) -> ShardReport {
    let mut diagnostics = Vec::new();
    let mut mappings = BTreeMap::new();
    match serde_json::from_slice::<Value>(index) {
        Ok(value) => {
            let weight_map = value.get("weight_map").and_then(Value::as_object);
            if let Some(map) = weight_map {
                for (tensor, shard_value) in map {
                    let Some(shard) = shard_value.as_str() else {
                        diagnostics.push(diagnostic(
                            "invalid_shard_entry",
                            "shard filename must be a string",
                            None,
                            Some(tensor.clone()),
                            None,
                        ));
                        continue;
                    };
                    mappings.insert(tensor.clone(), shard.to_owned());
                    match shards.get(shard) {
                        None => diagnostics.push(diagnostic(
                            "missing_shard",
                            format!("declared shard {shard:?} was not provided"),
                            Some(shard.to_owned()),
                            Some(tensor.clone()),
                            None,
                        )),
                        Some(names) if !names.contains(tensor) => diagnostics.push(diagnostic(
                            "inconsistent_shard_entry",
                            format!("shard {shard:?} does not contain declared tensor"),
                            Some(shard.to_owned()),
                            Some(tensor.clone()),
                            None,
                        )),
                        _ => {}
                    }
                }
                for (shard, names) in shards {
                    for tensor in names {
                        if mappings
                            .get(tensor)
                            .is_none_or(|declared| declared != shard)
                        {
                            diagnostics.push(diagnostic("unindexed_shard_tensor", format!("tensor in shard {shard:?} is missing or mapped elsewhere in index"), Some(shard.clone()), Some(tensor.clone()), None));
                        }
                    }
                }
            } else {
                diagnostics.push(diagnostic(
                    "invalid_shard_index",
                    "index must contain a weight_map object",
                    None,
                    None,
                    None,
                ));
            }
        }
        Err(error) => diagnostics.push(diagnostic(
            "invalid_shard_index",
            format!("invalid index JSON: {error}"),
            None,
            None,
            None,
        )),
    }
    ShardReport {
        valid: diagnostics.is_empty(),
        diagnostics,
        mappings,
    }
}
