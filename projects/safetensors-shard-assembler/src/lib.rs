use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_manifest_bytes: u64,
    pub max_files: usize,
    pub max_tensors: usize,
    pub max_header_bytes: u64,
    pub max_tensor_name_bytes: usize,
    pub max_dimensions: usize,
    pub max_shard_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_manifest_bytes: 16 * 1024 * 1024,
            max_files: 4096,
            max_tensors: 1_000_000,
            max_header_bytes: 100 * 1024 * 1024,
            max_tensor_name_bytes: 16 * 1024,
            max_dimensions: 64,
            max_shard_bytes: u64::MAX,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TensorPlan {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub byte_length: u64,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ShardPlan {
    pub shard: String,
    pub tensors: Vec<TensorPlan>,
    pub declared_bytes: u64,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub valid: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub plan: Vec<ShardPlan>,
}

struct Unique(Value);
impl<'de> serde::Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Unique;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("JSON without duplicate keys")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(Unique(Value::Bool(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(Unique(Value::from(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(Unique(Value::from(v)))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(Unique(Value::from(v)))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Unique(Value::from(v)))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(Unique(Value::from(v)))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Self::Value, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element::<Unique>()? {
                    v.push(x.0)
                }
                Ok(Unique(Value::Array(v)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Self::Value, A::Error> {
                let mut m = Map::new();
                while let Some(k) = a.next_key::<String>()? {
                    if m.contains_key(&k) {
                        return Err(serde::de::Error::custom("duplicate object key"));
                    }
                    m.insert(k, a.next_value::<Unique>()?.0);
                }
                Ok(Unique(Value::Object(m)))
            }
        }
        d.deserialize_any(V)
    }
}

fn diag(code: &'static str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code,
        message: message.into(),
    }
}
fn dtype_width(dtype: &str) -> Option<u64> {
    match dtype {
        "BOOL" | "U8" | "I8" | "F8_E4M3" | "F8_E5M2" => Some(1),
        "F16" | "BF16" | "I16" | "U16" => Some(2),
        "F32" | "I32" | "U32" => Some(4),
        "F64" | "I64" | "U64" => Some(8),
        _ => None,
    }
}
fn expected_bytes(dtype: &str, shape: &[u64]) -> Option<u64> {
    let elements = shape.iter().try_fold(1u64, |a, n| a.checked_mul(*n))?;
    elements.checked_mul(dtype_width(dtype)?)
}

#[derive(Clone, Debug)]
struct Meta {
    dtype: String,
    shape: Vec<u64>,
    bytes: u64,
    start: u64,
    end: u64,
}

fn parse_header(path: &Path, limits: &Limits) -> Result<BTreeMap<String, Meta>, Diagnostic> {
    let mut f =
        File::open(path).map_err(|e| diag("shard_io_error", format!("{}: {e}", path.display())))?;
    let file_len = f
        .metadata()
        .map_err(|e| diag("shard_io_error", e.to_string()))?
        .len();
    if file_len > limits.max_shard_bytes {
        return Err(diag(
            "shard_size_limit",
            format!("{} exceeds shard byte limit", path.display()),
        ));
    }
    if file_len < 8 {
        return Err(diag(
            "malformed_shard_header",
            format!("{} is shorter than header length", path.display()),
        ));
    }
    let mut len = [0; 8];
    f.read_exact(&mut len)
        .map_err(|e| diag("malformed_shard_header", e.to_string()))?;
    let header_len = u64::from_le_bytes(len);
    if header_len > limits.max_header_bytes {
        return Err(diag(
            "header_limit",
            format!("{} header exceeds limit", path.display()),
        ));
    }
    if header_len > file_len - 8 {
        return Err(diag(
            "malformed_shard_header",
            format!("{} header exceeds file", path.display()),
        ));
    }
    let size = usize::try_from(header_len)
        .map_err(|_| diag("header_limit", "header is too large for this platform"))?;
    let mut bytes = vec![0; size];
    f.read_exact(&mut bytes)
        .map_err(|e| diag("malformed_shard_header", e.to_string()))?;
    let payload_bytes = file_len - 8 - header_len;
    let Unique(root) = serde_json::from_slice(&bytes)
        .map_err(|e| diag("malformed_shard_header", e.to_string()))?;
    let root = root
        .as_object()
        .ok_or_else(|| diag("malformed_shard_header", "shard header must be an object"))?;
    let mut out = BTreeMap::new();
    for (name, value) in root {
        if name == "__metadata" {
            continue;
        }
        if name.len() > limits.max_tensor_name_bytes {
            return Err(diag(
                "tensor_name_limit",
                format!("tensor name {name:?} exceeds limit"),
            ));
        }
        let obj = value.as_object().ok_or_else(|| {
            diag(
                "malformed_tensor_metadata",
                format!("tensor {name:?} metadata must be an object"),
            )
        })?;
        let dtype = obj
            .get("dtype")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                diag(
                    "malformed_tensor_metadata",
                    format!("tensor {name:?} has invalid dtype"),
                )
            })?
            .to_owned();
        if dtype_width(&dtype).is_none() {
            return Err(diag(
                "unsupported_dtype",
                format!("tensor {name:?} has unsupported dtype {dtype:?}"),
            ));
        }
        let shape_value = obj.get("shape").and_then(Value::as_array).ok_or_else(|| {
            diag(
                "malformed_tensor_metadata",
                format!("tensor {name:?} has invalid shape"),
            )
        })?;
        if shape_value.len() > limits.max_dimensions {
            return Err(diag(
                "dimension_limit",
                format!("tensor {name:?} has too many dimensions"),
            ));
        }
        let shape = shape_value
            .iter()
            .map(|v| {
                v.as_u64().ok_or_else(|| {
                    diag(
                        "malformed_tensor_metadata",
                        format!("tensor {name:?} has invalid dimension"),
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let offsets = obj
            .get("data_offsets")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 2)
            .ok_or_else(|| {
                diag(
                    "malformed_tensor_metadata",
                    format!("tensor {name:?} has invalid data_offsets"),
                )
            })?;
        let start = offsets[0].as_u64().ok_or_else(|| {
            diag(
                "malformed_tensor_metadata",
                format!("tensor {name:?} has invalid start offset"),
            )
        })?;
        let end = offsets[1].as_u64().ok_or_else(|| {
            diag(
                "malformed_tensor_metadata",
                format!("tensor {name:?} has invalid end offset"),
            )
        })?;
        let bytes = end.checked_sub(start).ok_or_else(|| {
            diag(
                "invalid_byte_span",
                format!("tensor {name:?} offsets are reversed"),
            )
        })?;
        if end > payload_bytes {
            return Err(diag(
                "invalid_byte_span",
                format!("tensor {name:?} ends beyond shard payload"),
            ));
        }
        let expected = expected_bytes(&dtype, &shape).ok_or_else(|| {
            diag(
                "invalid_byte_span",
                format!("tensor {name:?} declared size overflows or dtype is unsupported"),
            )
        })?;
        if bytes != expected {
            return Err(diag(
                "byte_span_mismatch",
                format!("tensor {name:?} declares {bytes} bytes, expected {expected}"),
            ));
        }
        out.insert(
            name.clone(),
            Meta {
                dtype,
                shape,
                bytes,
                start,
                end,
            },
        );
    }
    let mut ranges: Vec<_> = out
        .iter()
        .map(|(name, meta)| (meta.start, meta.end, name))
        .collect();
    ranges.sort_by_key(|(start, end, _)| (*start, *end));
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(diag(
                "overlapping_tensor_ranges",
                format!(
                    "tensors {:?} and {:?} have overlapping payload ranges",
                    pair[0].2, pair[1].2
                ),
            ));
        }
    }
    Ok(out)
}

/// Validate an index and read only bounded SafeTensors headers. Payload data is never read.
pub fn plan(index_path: &Path, limits: &Limits) -> Report {
    let mut diagnostics = Vec::new();
    let manifest_len = match std::fs::metadata(index_path) {
        Ok(m) => m.len(),
        Err(e) => {
            return Report {
                valid: false,
                diagnostics: vec![diag("manifest_io_error", e.to_string())],
                plan: vec![],
            }
        }
    };
    if manifest_len > limits.max_manifest_bytes {
        return Report {
            valid: false,
            diagnostics: vec![diag(
                "manifest_size_limit",
                format!(
                    "manifest size {manifest_len} exceeds limit {}",
                    limits.max_manifest_bytes
                ),
            )],
            plan: vec![],
        };
    }
    let bytes = match std::fs::read(index_path) {
        Ok(v) => v,
        Err(e) => {
            return Report {
                valid: false,
                diagnostics: vec![diag("manifest_io_error", e.to_string())],
                plan: vec![],
            }
        }
    };
    let parsed: Result<Unique, _> = serde_json::from_slice(&bytes);
    let root = match parsed {
        Ok(Unique(v)) => v,
        Err(e) => {
            return Report {
                valid: false,
                diagnostics: vec![diag("malformed_manifest", e.to_string())],
                plan: vec![],
            }
        }
    };
    let root = match root.as_object() {
        Some(v) => v,
        None => {
            return Report {
                valid: false,
                diagnostics: vec![diag("malformed_manifest", "manifest must be a JSON object")],
                plan: vec![],
            }
        }
    };
    let declared_total = match root
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|m| m.get("total_size"))
    {
        None => None,
        Some(value) => match value.as_u64() {
            Some(size) => Some(size),
            None => {
                return Report {
                    valid: false,
                    diagnostics: vec![diag(
                        "malformed_manifest",
                        "metadata.total_size must be a non-negative integer",
                    )],
                    plan: vec![],
                }
            }
        },
    };
    let weight_map = match root.get("weight_map").and_then(Value::as_object) {
        Some(v) => v,
        None => {
            return Report {
                valid: false,
                diagnostics: vec![diag("malformed_manifest", "weight_map must be an object")],
                plan: vec![],
            }
        }
    };
    if weight_map.len() > limits.max_tensors {
        return Report {
            valid: false,
            diagnostics: vec![diag(
                "tensor_limit",
                format!(
                    "tensor count {} exceeds limit {}",
                    weight_map.len(),
                    limits.max_tensors
                ),
            )],
            plan: vec![],
        };
    }
    let mut ownership = BTreeMap::<String, String>::new();
    for (tensor, shard) in weight_map {
        if tensor.len() > limits.max_tensor_name_bytes {
            diagnostics.push(diag(
                "tensor_name_limit",
                format!("tensor name {tensor:?} exceeds limit"),
            ));
            continue;
        }
        let Some(shard) = shard.as_str() else {
            diagnostics.push(diag(
                "malformed_manifest",
                format!("shard for tensor {tensor:?} must be a string"),
            ));
            continue;
        };
        let safe = Path::new(shard);
        if shard.is_empty()
            || safe.is_absolute()
            || safe
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            diagnostics.push(diag(
                "unsafe_shard_path",
                format!("invalid shard path {shard:?}"),
            ));
            continue;
        }
        ownership.insert(tensor.clone(), shard.to_owned());
    }
    let base = index_path.parent().unwrap_or_else(|| Path::new("."));
    let mut shard_names: BTreeSet<String> = ownership.values().cloned().collect();
    if let Ok(entries) = std::fs::read_dir(base) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "safetensors")
            {
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    shard_names.insert(name.to_owned());
                }
            }
        }
    }
    if shard_names.len() > limits.max_files {
        diagnostics.push(diag(
            "file_limit",
            format!(
                "shard count {} exceeds limit {}",
                shard_names.len(),
                limits.max_files
            ),
        ));
        return Report {
            valid: false,
            diagnostics,
            plan: vec![],
        };
    }
    let mut actual = BTreeMap::<String, Vec<(String, Meta)>>::new();
    let mut plans = Vec::new();
    for shard in std::mem::take(&mut shard_names) {
        let path = base.join(&shard);
        match parse_header(&path, limits) {
            Err(e) => {
                let error = if e.code == "shard_io_error" && !path.exists() {
                    diag("missing_shard", format!("missing shard {shard:?}"))
                } else {
                    e
                };
                diagnostics.push(error);
            }
            Ok(tensors) => {
                let mut shard_plan = ShardPlan {
                    shard: shard.clone(),
                    tensors: Vec::new(),
                    declared_bytes: 0,
                };
                for (name, meta) in tensors {
                    actual
                        .entry(name.clone())
                        .or_default()
                        .push((shard.clone(), meta.clone()));
                    if let Some(expected_shard) = ownership.get(&name) {
                        if expected_shard == &shard {
                            shard_plan.declared_bytes = shard_plan
                                .declared_bytes
                                .checked_add(meta.bytes)
                                .unwrap_or_else(|| {
                                    diagnostics.push(diag(
                                        "byte_count_overflow",
                                        format!("byte sum overflow in shard {shard:?}"),
                                    ));
                                    u64::MAX
                                });
                            shard_plan.tensors.push(TensorPlan {
                                name,
                                dtype: meta.dtype,
                                shape: meta.shape,
                                byte_length: meta.bytes,
                            });
                        }
                    }
                }
                shard_plan.tensors.sort_by(|a, b| a.name.cmp(&b.name));
                plans.push(shard_plan);
            }
        }
    }
    if let Some(expected) = declared_total {
        let observed = plans
            .iter()
            .try_fold(0u64, |sum, shard| sum.checked_add(shard.declared_bytes));
        match observed {
            Some(actual) if actual != expected => diagnostics.push(diag(
                "total_size_mismatch",
                format!("metadata.total_size is {expected}, indexed tensor spans total {actual}"),
            )),
            None => diagnostics.push(diag(
                "byte_count_overflow",
                "total indexed byte count overflowed",
            )),
            _ => (),
        }
    }
    for (tensor, shard) in &ownership {
        match actual.get(tensor) {
            None => diagnostics.push(diag(
                "missing_tensor",
                format!("indexed tensor {tensor:?} is absent from shard {shard:?}"),
            )),
            Some(owners) => {
                let names = owners
                    .iter()
                    .map(|(s, _)| s.as_str())
                    .collect::<BTreeSet<_>>();
                if names.len() > 1 {
                    diagnostics.push(diag(
                        "duplicate_tensor_ownership",
                        format!("tensor {tensor:?} occurs in shards {:?}", names),
                    ));
                }
                for (owner, meta) in owners {
                    if owner != shard {
                        diagnostics.push(diag(
                            "tensor_ownership_mismatch",
                            format!(
                                "tensor {tensor:?} is indexed in {shard:?} but found in {owner:?}"
                            ),
                        ));
                    }
                    if let Some((_, first)) = owners.first() {
                        if meta.dtype != first.dtype || meta.shape != first.shape {
                            diagnostics.push(diag("inconsistent_tensor_metadata",format!("tensor {tensor:?} has inconsistent dtype or shape across shards")));
                            break;
                        }
                    }
                }
            }
        }
    }
    plans.sort_by(|a, b| a.shard.cmp(&b.shard));
    diagnostics.sort_by(|a, b| a.code.cmp(b.code).then_with(|| a.message.cmp(&b.message)));
    Report {
        valid: diagnostics.is_empty(),
        diagnostics,
        plan: plans,
    }
}

pub fn plan_file(index: impl AsRef<Path>, limits: &Limits) -> Report {
    plan(index.as_ref(), limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    fn temp() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "shard-assembler-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn shard(path: &Path, tensors: &[(&str, &str, &str, u64)]) {
        let body = format!(
            "{{{}}}",
            tensors
                .iter()
                .map(|(n, d, s, e)| format!(
                    "\"{n}\":{{\"dtype\":\"{d}\",\"shape\":[{s}],\"data_offsets\":[0,{e}]}}"
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut f = File::create(path).unwrap();
        f.write_all(&(body.len() as u64).to_le_bytes()).unwrap();
        f.write_all(body.as_bytes()).unwrap();
        let payload_size = tensors.iter().map(|(_, _, _, end)| *end).max().unwrap_or(0);
        f.write_all(&vec![0; payload_size as usize]).unwrap();
    }
    #[test]
    fn plans_headers_and_reports_duplicate_ownership_without_payload_reads() {
        let d = temp();
        shard(&d.join("a.safetensors"), &[("x", "F32", "2", 8)]);
        shard(&d.join("b.safetensors"), &[("x", "F32", "2", 8)]);
        std::fs::write(
            d.join("index.json"),
            r#"{"metadata":{"total_size":16},"weight_map":{"x":"a.safetensors"}}"#,
        )
        .unwrap();
        let r = plan(&d.join("index.json"), &Limits::default());
        assert!(!r.valid);
        assert!(r
            .diagnostics
            .iter()
            .any(|x| x.code == "duplicate_tensor_ownership"));
        assert_eq!(r.plan[0].tensors[0].byte_length, 8);
        let _ = std::fs::remove_dir_all(d);
    }
    #[test]
    fn rejects_size_and_byte_span_mismatch() {
        let d = temp();
        shard(&d.join("a.safetensors"), &[("x", "F32", "2", 4)]);
        std::fs::write(
            d.join("index.json"),
            r#"{"weight_map":{"x":"a.safetensors"}}"#,
        )
        .unwrap();
        let small = Limits {
            max_manifest_bytes: 1,
            ..Limits::default()
        };
        assert_eq!(
            plan(&d.join("index.json"), &small).diagnostics[0].code,
            "manifest_size_limit"
        );
        let normal = Limits {
            max_manifest_bytes: 1000,
            ..Limits::default()
        };
        assert_eq!(
            plan(&d.join("index.json"), &normal).diagnostics[0].code,
            "byte_span_mismatch"
        );
        let _ = std::fs::remove_dir_all(d);
    }
}
