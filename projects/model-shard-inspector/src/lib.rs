use serde::{de, Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TENSORS: usize = 200_000;
pub const MAX_SHARDS: usize = 16_384;
pub const MAX_RANK: usize = 32;
pub const MAX_NAME_BYTES: usize = 4096;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Manifest {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub shards: Vec<Shard>,
    #[serde(default)]
    pub tensors: Vec<Tensor>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Shard {
    pub name: String,
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Tensor {
    pub name: String,
    pub shard: String,
    #[serde(default)]
    pub shape: Option<Vec<u64>>,
    #[serde(default)]
    pub dtype: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
struct IndexFile {
    #[serde(deserialize_with = "unique_map")]
    weight_map: Vec<(String, String)>,
    #[serde(default)]
    metadata: IndexMetadata,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct IndexMetadata {
    total_size: Option<u64>,
}

fn unique_map<'de, D>(deserializer: D) -> Result<Vec<(String, String)>, D::Error>
where
    D: Deserializer<'de>,
{
    struct MapVisitor;
    impl<'de> de::Visitor<'de> for MapVisitor {
        type Value = Vec<(String, String)>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map of tensor names to shard names")
        }
        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: de::MapAccess<'de>,
        {
            let mut entries = Vec::new();
            let mut names = BTreeSet::new();
            while let Some((name, shard)) = map.next_entry::<String, String>()? {
                if !names.insert(name.clone()) {
                    return Err(de::Error::custom(format!(
                        "duplicate tensor mapping {name}"
                    )));
                }
                entries.push((name, shard));
                if entries.len() > MAX_TENSORS {
                    return Err(de::Error::custom(format!(
                        "tensor count exceeds {MAX_TENSORS}"
                    )));
                }
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(MapVisitor)
}

pub fn parse_bounded(bytes: &[u8]) -> Result<Manifest, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("metadata exceeds {MAX_INPUT_BYTES} byte limit"));
    }
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON: {e}"))?;
    if value.get("weight_map").is_some() {
        // Deserialize the original bytes so duplicate object keys remain observable.
        let index: IndexFile =
            serde_json::from_slice(bytes).map_err(|e| format!("invalid checkpoint index: {e}"))?;
        let mut shards: BTreeSet<String> =
            index.weight_map.iter().map(|(_, s)| s.clone()).collect();
        if shards.len() > MAX_SHARDS {
            return Err(format!("shard count exceeds {MAX_SHARDS}"));
        }
        let total_size = index.metadata.total_size;
        let mut shard_records: Vec<_> = shards
            .iter()
            .cloned()
            .map(|name| Shard {
                name,
                size_bytes: None,
            })
            .collect();
        if shard_records.len() == 1 && total_size.is_some() {
            shard_records[0].size_bytes = total_size;
        }
        shards.clear();
        let tensors = index
            .weight_map
            .into_iter()
            .map(|(name, shard)| Tensor {
                name,
                shard,
                shape: None,
                dtype: None,
                size_bytes: None,
            })
            .collect();
        return Ok(Manifest {
            format: Some("huggingface-weight-map".into()),
            shards: shard_records,
            tensors,
        });
    }
    let manifest: Manifest =
        serde_json::from_value(value).map_err(|e| format!("invalid manifest: {e}"))?;
    if manifest.tensors.len() > MAX_TENSORS {
        return Err(format!("tensor count exceeds {MAX_TENSORS}"));
    }
    if manifest.shards.len() > MAX_SHARDS {
        return Err(format!("shard count exceeds {MAX_SHARDS}"));
    }
    for item in manifest
        .shards
        .iter()
        .flat_map(|s| std::iter::once(s.name.as_str()))
        .chain(
            manifest
                .tensors
                .iter()
                .flat_map(|t| [t.name.as_str(), t.shard.as_str()]),
        )
    {
        if item.len() > MAX_NAME_BYTES {
            return Err(format!("name exceeds {MAX_NAME_BYTES} byte limit"));
        }
    }
    Ok(manifest)
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub tensor: Option<String>,
    pub shard: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Inspection {
    pub valid: bool,
    pub tensor_count: usize,
    pub shard_count: usize,
    pub diagnostics: Vec<Diagnostic>,
}

fn issue(
    out: &mut Vec<Diagnostic>,
    code: &str,
    tensor: Option<&str>,
    shard: Option<&str>,
    message: String,
) {
    out.push(Diagnostic {
        code: code.into(),
        tensor: tensor.map(str::to_owned),
        shard: shard.map(str::to_owned),
        message,
    });
}

fn dtype_bytes(dtype: &str) -> Option<u64> {
    match dtype.to_ascii_uppercase().as_str() {
        "BOOL" | "I8" | "U8" | "F8_E4M3" | "F8_E5M2" => Some(1),
        "I16" | "U16" | "F16" | "BF16" => Some(2),
        "I32" | "U32" | "F32" => Some(4),
        "I64" | "U64" | "F64" => Some(8),
        _ => None,
    }
}

pub fn inspect(manifest: &Manifest) -> Inspection {
    let mut diagnostics = Vec::new();
    let mut shard_names = BTreeSet::new();
    for shard in &manifest.shards {
        if !shard_names.insert(shard.name.as_str()) {
            issue(
                &mut diagnostics,
                "duplicate_shard",
                None,
                Some(&shard.name),
                "shard is declared more than once".into(),
            );
        }
    }
    let mut mappings: BTreeMap<&str, Vec<&Tensor>> = BTreeMap::new();
    let mut referenced = BTreeSet::new();
    for tensor in &manifest.tensors {
        mappings.entry(&tensor.name).or_default().push(tensor);
        referenced.insert(tensor.shard.as_str());
        if !shard_names.contains(tensor.shard.as_str()) {
            issue(
                &mut diagnostics,
                "missing_shard",
                Some(&tensor.name),
                Some(&tensor.shard),
                "tensor references an undeclared shard".into(),
            );
        }
        if let Some(shape) = &tensor.shape {
            if shape.len() > MAX_RANK {
                issue(
                    &mut diagnostics,
                    "rank_limit",
                    Some(&tensor.name),
                    Some(&tensor.shard),
                    format!("rank {} exceeds limit {MAX_RANK}", shape.len()),
                );
            }
        }
        if let Some(dtype) = &tensor.dtype {
            if dtype_bytes(dtype).is_none() {
                issue(
                    &mut diagnostics,
                    "unsupported_dtype",
                    Some(&tensor.name),
                    Some(&tensor.shard),
                    format!("cannot verify byte size for dtype {dtype}"),
                );
            }
        }
        if let (Some(shape), Some(dtype), Some(size)) =
            (&tensor.shape, &tensor.dtype, tensor.size_bytes)
        {
            if let Some(width) = dtype_bytes(dtype) {
                let elements = shape.iter().try_fold(1u64, |n, d| n.checked_mul(*d));
                match elements.and_then(|n| n.checked_mul(width)) {
                    Some(expected) if expected != size => issue(&mut diagnostics, "tensor_size_mismatch", Some(&tensor.name), Some(&tensor.shard), format!("declared size is {size} bytes, shape and dtype require {expected} bytes")),
                    None => issue(&mut diagnostics, "tensor_size_overflow", Some(&tensor.name), Some(&tensor.shard), "shape and dtype byte count overflows u64".into()),
                    _ => {}
                }
            }
        }
    }
    for (name, records) in mappings {
        if records.len() > 1 {
            let destinations: BTreeSet<_> = records.iter().map(|t| t.shard.as_str()).collect();
            let code = if destinations.len() > 1 {
                "inconsistent_mapping"
            } else {
                "duplicate_tensor"
            };
            issue(
                &mut diagnostics,
                code,
                Some(name),
                None,
                if destinations.len() > 1 {
                    format!("tensor is mapped to {} shards", destinations.len())
                } else {
                    "tensor metadata is declared more than once".into()
                },
            );
            let reference = records[0];
            for other in records.iter().skip(1) {
                if reference.shape != other.shape
                    || reference.dtype != other.dtype
                    || reference.size_bytes != other.size_bytes
                {
                    issue(
                        &mut diagnostics,
                        "tensor_metadata_mismatch",
                        Some(name),
                        Some(&other.shard),
                        "duplicate tensor declarations disagree on shape, dtype, or size".into(),
                    );
                }
            }
        }
    }
    for shard in &manifest.shards {
        if !referenced.contains(shard.name.as_str()) {
            issue(
                &mut diagnostics,
                "unreferenced_shard",
                None,
                Some(&shard.name),
                "declared shard contains no mapped tensors".into(),
            );
        }
        if let Some(declared) = shard.size_bytes {
            let known_sum = manifest
                .tensors
                .iter()
                .filter(|t| t.shard == shard.name)
                .try_fold(0u64, |sum, t| sum.checked_add(t.size_bytes?));
            if let Some(sum) = known_sum {
                if sum != declared {
                    issue(&mut diagnostics, "shard_size_mismatch", None, Some(&shard.name), format!("declared shard size is {declared} bytes, tensor sizes sum to {sum} bytes"));
                }
            }
        }
    }
    diagnostics.sort_by(|a, b| {
        a.tensor
            .cmp(&b.tensor)
            .then(a.shard.cmp(&b.shard))
            .then(a.code.cmp(&b.code))
            .then(a.message.cmp(&b.message))
    });
    Inspection {
        valid: diagnostics.is_empty(),
        tensor_count: manifest.tensors.len(),
        shard_count: manifest.shards.len(),
        diagnostics,
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Comparison {
    pub added: Vec<Tensor>,
    pub removed: Vec<Tensor>,
    pub changed: Vec<TensorChange>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TensorChange {
    pub name: String,
    pub before: Tensor,
    pub after: Tensor,
}

pub fn compare(before: &Manifest, after: &Manifest) -> Comparison {
    let a: BTreeMap<_, _> = before
        .tensors
        .iter()
        .map(|t| (t.name.as_str(), t))
        .collect();
    let b: BTreeMap<_, _> = after.tensors.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut result = Comparison {
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    };
    for (name, tensor) in &b {
        match a.get(name) {
            None => result.added.push((*tensor).clone()),
            Some(old) if *old != *tensor => result.changed.push(TensorChange {
                name: (*name).to_owned(),
                before: (*old).clone(),
                after: (*tensor).clone(),
            }),
            _ => {}
        }
    }
    for (name, tensor) in &a {
        if !b.contains_key(name) {
            result.removed.push((*tensor).clone());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_coverage_duplicates_and_tensor_layout_issues() {
        let input = br#"{"format":"model-shard-inspector/v1","shards":[{"name":"a"},{"name":"empty"}],"tensors":[{"name":"w","shard":"missing","shape":[2,2],"dtype":"F32","size_bytes":8},{"name":"w","shard":"a","shape":[2,2],"dtype":"F32","size_bytes":16}]}"#;
        let report = inspect(&parse_bounded(input).unwrap());
        let codes: Vec<_> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"missing_shard"));
        assert!(codes.contains(&"inconsistent_mapping"));
        assert!(codes.contains(&"tensor_size_mismatch"));
        assert!(codes.contains(&"unreferenced_shard"));
    }

    #[test]
    fn parses_hugging_face_index_and_rejects_duplicate_json_keys() {
        let index = br#"{"metadata":{"total_size":12},"weight_map":{"x":"model-1.safetensors","y":"model-2.safetensors"}}"#;
        let manifest = parse_bounded(index).unwrap();
        assert_eq!(manifest.tensors.len(), 2);
        assert!(parse_bounded(br#"{"weight_map":{"x":"a","x":"b"}}"#)
            .unwrap_err()
            .contains("duplicate tensor mapping"));
    }

    #[test]
    fn rejects_oversized_metadata_before_parsing() {
        let bytes = vec![b' '; MAX_INPUT_BYTES + 1];
        assert!(parse_bounded(&bytes).unwrap_err().contains("byte limit"));
    }

    #[test]
    fn accepts_complete_multishard_checkpoint_and_reports_duplicate_shards() {
        let input = br#"{"format":"model-shard-inspector/v1","shards":[{"name":"a","size_bytes":8},{"name":"b","size_bytes":16}],"tensors":[{"name":"x","shard":"a","shape":[2],"dtype":"F32","size_bytes":8},{"name":"y","shard":"b","shape":[1,2],"dtype":"F64","size_bytes":16}]}"#;
        let manifest = parse_bounded(input).unwrap();
        assert!(inspect(&manifest).valid);
        let mut duplicate = manifest.clone();
        duplicate.shards.push(Shard {
            name: "a".into(),
            size_bytes: None,
        });
        assert!(inspect(&duplicate)
            .diagnostics
            .iter()
            .any(|d| d.code == "duplicate_shard"));
    }
}
