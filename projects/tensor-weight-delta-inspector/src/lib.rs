use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const DEFAULT_HEADER_LIMIT: u64 = 100 * 1024 * 1024;
const DEFAULT_SAMPLE_BUDGET: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TensorInfo {
    pub name: String,
    pub shape: Vec<u64>,
    pub dtype: String,
    pub shard: String,
    pub data_offset: u64,
    pub data_len: u64,
    pub element_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Inventory {
    pub root: String,
    pub tensors: BTreeMap<String, TensorInfo>,
    pub shards: Vec<String>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CompareOptions {
    pub sample_values: bool,
    pub sample_count: usize,
    pub sample_budget_bytes: usize,
    pub absolute_tolerance: f64,
    pub relative_tolerance: f64,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self { sample_values: false, sample_count: 16, sample_budget_bytes: DEFAULT_SAMPLE_BUDGET, absolute_tolerance: 0.0, relative_tolerance: 0.0 }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TensorFinding {
    pub name: String,
    pub status: String,
    pub reference_shape: Option<Vec<u64>>,
    pub candidate_shape: Option<Vec<u64>>,
    pub reference_dtype: Option<String>,
    pub candidate_dtype: Option<String>,
    pub reference_shard: Option<String>,
    pub candidate_shard: Option<String>,
    pub sampled_values: usize,
    pub changed_values: usize,
    pub max_absolute_delta: Option<f64>,
    pub max_relative_delta: Option<f64>,
    pub skipped_data: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComparisonReport {
    pub schema_version: u32,
    pub reference: String,
    pub candidate: String,
    pub policy: NumericPolicy,
    pub findings: Vec<TensorFinding>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NumericPolicy {
    pub sampling: String,
    pub requested_samples: usize,
    pub total_sample_budget_bytes: usize,
    pub absolute_tolerance: f64,
    pub relative_tolerance: f64,
}

#[derive(Debug, Deserialize)]
struct HeaderTensor {
    dtype: String,
    shape: Vec<u64>,
    data_offsets: [u64; 2],
}

pub fn read_inventory(path: impl AsRef<Path>) -> io::Result<Inventory> {
    let root = path.as_ref();
    let mut shards = Vec::new();
    if root.is_file() {
        if root.extension().and_then(|s| s.to_str()) != Some("safetensors") {
            return Err(invalid("input file must have .safetensors extension"));
        }
        shards.push(root.to_path_buf());
    } else if root.is_dir() {
        let index_path = root.join("model.safetensors.index.json");
        if index_path.exists() {
            let index: serde_json::Value = serde_json::from_reader(File::open(&index_path)?)
                .map_err(|e| invalid(format!("invalid safetensors index: {e}")))?;
            let weight_map = index.get("weight_map").and_then(serde_json::Value::as_object)
                .ok_or_else(|| invalid("index is missing object field weight_map"))?;
            let declared: BTreeSet<String> = weight_map.values().filter_map(serde_json::Value::as_str).map(str::to_owned).collect();
            for shard in declared { shards.push(root.join(shard)); }
        } else {
            for entry in std::fs::read_dir(root)? {
                let path = entry?.path();
                if path.extension().and_then(|s| s.to_str()) == Some("safetensors") { shards.push(path); }
            }
            shards.sort();
        }
    } else { return Err(io::Error::new(io::ErrorKind::NotFound, format!("input not found: {}", root.display()))); }
    if shards.is_empty() { return Err(invalid("no safetensors shards found")); }

    let mut tensors = BTreeMap::new();
    let mut diagnostics = Vec::new();
    let mut shard_names = Vec::new();
    for shard_path in shards {
        let name = shard_path.file_name().and_then(|v| v.to_str()).unwrap_or("shard").to_string();
        shard_names.push(name.clone());
        for info in read_shard(&shard_path, &name)? {
            if tensors.insert(info.name.clone(), info).is_some() {
                return Err(invalid("duplicate tensor name across shards"));
            }
        }
    }
    shard_names.sort();
    if root.is_dir() {
        let index_path = root.join("model.safetensors.index.json");
        if index_path.exists() {
            let index: serde_json::Value = serde_json::from_reader(File::open(index_path)?)
                .map_err(|e| invalid(format!("invalid safetensors index: {e}")))?;
            if let Some(map) = index.get("weight_map").and_then(serde_json::Value::as_object) {
                for (tensor, shard) in map {
                    match (tensors.get(tensor), shard.as_str()) {
                        (None, _) => diagnostics.push(format!("index tensor {tensor} is absent from declared shards")),
                        (Some(info), Some(declared)) if info.shard != declared => diagnostics.push(format!("index maps {tensor} to {declared}, found in {}", info.shard)),
                        _ => {}
                    }
                }
                for name in tensors.keys() {
                    if !map.contains_key(name) { diagnostics.push(format!("tensor {name} is not declared by index")); }
                }
            }
        }
    }
    Ok(Inventory { root: root.display().to_string(), tensors, shards: shard_names, diagnostics })
}

fn read_shard(path: &Path, shard: &str) -> io::Result<Vec<TensorInfo>> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 8 { return Err(invalid(format!("{} is shorter than a safetensors header prefix", path.display()))); }
    let mut prefix = [0; 8]; file.read_exact(&mut prefix)?;
    let header_len = u64::from_le_bytes(prefix);
    if header_len == 0 || header_len > DEFAULT_HEADER_LIMIT || header_len > file_len - 8 {
        return Err(invalid(format!("invalid or excessive header length in {}", path.display())));
    }
    let header_size = usize::try_from(header_len).map_err(|_| invalid("header cannot fit address space"))?;
    let mut header = vec![0; header_size]; file.read_exact(&mut header)?;
    let entries: BTreeMap<String, HeaderTensor> = serde_json::from_slice(&header)
        .map_err(|e| invalid(format!("invalid header in {}: {e}", path.display())))?;
    let data_start = 8 + header_len;
    let data_len = file_len - data_start;
    let mut result = Vec::new();
    for (name, tensor) in entries {
        if name == "__metadata__" { continue; }
        let [start, end] = tensor.data_offsets;
        if start > end || end > data_len { return Err(invalid(format!("invalid data offsets for tensor {name}"))); }
        let count = tensor.shape.iter().try_fold(1u64, |acc, dim| acc.checked_mul(*dim))
            .ok_or_else(|| invalid(format!("element count overflows for {name}")))?;
        result.push(TensorInfo { name, shape: tensor.shape, dtype: tensor.dtype, shard: shard.to_owned(), data_offset: data_start + start, data_len: end - start, element_count: count });
    }
    Ok(result)
}

pub fn compare(reference_path: impl AsRef<Path>, candidate_path: impl AsRef<Path>, options: &CompareOptions) -> io::Result<ComparisonReport> {
    if !options.absolute_tolerance.is_finite() || options.absolute_tolerance < 0.0 || !options.relative_tolerance.is_finite() || options.relative_tolerance < 0.0 {
        return Err(invalid("tolerances must be finite and non-negative"));
    }
    let reference = read_inventory(&reference_path)?;
    let candidate = read_inventory(&candidate_path)?;
    let names: BTreeSet<String> = reference.tensors.keys().chain(candidate.tensors.keys()).cloned().collect();
    let mut findings = Vec::with_capacity(names.len());
    for name in names {
        let a = reference.tensors.get(&name); let b = candidate.tensors.get(&name);
        let mut finding = TensorFinding { name: name.clone(), status: String::new(), reference_shape: a.map(|v| v.shape.clone()), candidate_shape: b.map(|v| v.shape.clone()), reference_dtype: a.map(|v| v.dtype.clone()), candidate_dtype: b.map(|v| v.dtype.clone()), reference_shard: a.map(|v| v.shard.clone()), candidate_shard: b.map(|v| v.shard.clone()), sampled_values: 0, changed_values: 0, max_absolute_delta: None, max_relative_delta: None, skipped_data: None };
        finding.status = match (a, b) {
            (None, Some(_)) => "added".to_owned(), (Some(_), None) => "missing".to_owned(),
            (Some(a), Some(b)) if a.shape != b.shape => "reshaped".to_owned(),
            (Some(a), Some(b)) if a.dtype != b.dtype => "dtype_changed".to_owned(),
            (Some(a), Some(b)) => {
                if options.sample_values {
                    sample_tensor_pair(&mut finding, &reference_path, a, &candidate_path, b, options)?;
                }
                if finding.changed_values > 0 { "values_changed".to_owned() }
                else if options.sample_values && finding.skipped_data.is_none() { "unchanged".to_owned() }
                else { "metadata_match".to_owned() }
            },
            _ => unreachable!(),
        };
        findings.push(finding);
    }
    let mut diagnostics = reference.diagnostics.clone(); diagnostics.extend(candidate.diagnostics.clone());
    Ok(ComparisonReport { schema_version: 1, reference: reference.root, candidate: candidate.root,
        policy: NumericPolicy { sampling: "evenly spaced linear element positions; deterministic; first and last included when count > 1".into(), requested_samples: options.sample_count, total_sample_budget_bytes: options.sample_budget_bytes, absolute_tolerance: options.absolute_tolerance, relative_tolerance: options.relative_tolerance }, findings, diagnostics })
}

fn sample_tensor_pair(finding: &mut TensorFinding, root_a: impl AsRef<Path>, a: &TensorInfo, root_b: impl AsRef<Path>, b: &TensorInfo, options: &CompareOptions) -> io::Result<()> {
    if options.sample_count == 0 { finding.skipped_data = Some("sample count is zero".into()); return Ok(()); }
    let width = dtype_width(&a.dtype);
    if width.is_none() || dtype_width(&b.dtype).is_none() { finding.skipped_data = Some(format!("unsupported numeric dtype {} or {}", a.dtype, b.dtype)); return Ok(()); }
    let width = width.unwrap_or(0);
    if a.data_len != a.element_count.saturating_mul(u64::from(width)) || b.data_len != b.element_count.saturating_mul(u64::from(width)) {
        finding.skipped_data = Some("encoded data length does not match fixed-width dtype and shape".into()); return Ok(());
    }
    let samples = options.sample_count.min(usize::try_from(a.element_count).unwrap_or(usize::MAX));
    if samples == 0 { return Ok(()); }
    let total_needed = samples.saturating_mul(width as usize).saturating_mul(2);
    if total_needed > options.sample_budget_bytes { finding.skipped_data = Some(format!("sample requires {total_needed} bytes, exceeding budget {}", options.sample_budget_bytes)); return Ok(()); }
    let path_a = shard_path(root_a.as_ref(), &a.shard); let path_b = shard_path(root_b.as_ref(), &b.shard);
    let mut file_a = File::open(path_a)?; let mut file_b = File::open(path_b)?;
    for i in 0..samples {
        let index = if samples == 1 { 0 } else { (i as u128 * (a.element_count - 1) as u128 / (samples - 1) as u128) as u64 };
        let va = read_number(&mut file_a, a, index, width)?; let vb = read_number(&mut file_b, b, index, width)?;
        finding.sampled_values += 1;
        let delta = (va - vb).abs();
        let denom = va.abs().max(vb.abs());
        let relative = if denom == 0.0 { 0.0 } else { delta / denom };
        finding.max_absolute_delta = Some(finding.max_absolute_delta.unwrap_or(0.0).max(delta));
        finding.max_relative_delta = Some(finding.max_relative_delta.unwrap_or(0.0).max(relative));
        if !va.is_finite() || !vb.is_finite() || delta > options.absolute_tolerance && relative > options.relative_tolerance { finding.changed_values += 1; }
    }
    Ok(())
}

fn read_number(file: &mut File, info: &TensorInfo, index: u64, width: u8) -> io::Result<f64> {
    let offset = info.data_offset.checked_add(index.saturating_mul(u64::from(width))).ok_or_else(|| invalid("sample offset overflow"))?;
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = [0; 8]; file.read_exact(&mut bytes[..width as usize])?;
    let value = match info.dtype.as_str() {
        "F64" => f64::from_le_bytes(bytes),
        "F32" => f32::from_le_bytes(bytes[..4].try_into().map_err(|_| invalid("bad f32 sample"))?) as f64,
        "F16" => half_to_f64(u16::from_le_bytes([bytes[0], bytes[1]])),
        "BF16" => f32::from_bits(u32::from(u16::from_le_bytes([bytes[0], bytes[1]])) << 16) as f64,
        "I64" => i64::from_le_bytes(bytes) as f64,
        "I32" => i32::from_le_bytes(bytes[..4].try_into().map_err(|_| invalid("bad i32 sample"))?) as f64,
        "I16" => i16::from_le_bytes([bytes[0], bytes[1]]) as f64,
        "I8" => bytes[0] as i8 as f64,
        "U64" => u64::from_le_bytes(bytes) as f64,
        "U32" => u32::from_le_bytes(bytes[..4].try_into().map_err(|_| invalid("bad u32 sample"))?) as f64,
        "U16" => u16::from_le_bytes([bytes[0], bytes[1]]) as f64,
        "U8" => bytes[0] as f64,
        _ => return Err(invalid("unsupported dtype in sample reader")),
    };
    Ok(value)
}

fn half_to_f64(bits: u16) -> f64 {
    let sign = ((bits >> 15) & 1) as u32; let exp = ((bits >> 10) & 0x1f) as u32; let mantissa = (bits & 0x3ff) as u32;
    let fbits = match exp {
        0 if mantissa == 0 => sign << 31,
        0 => { let mut m = mantissa; let mut e = 113u32; while m & 0x400 == 0 { m <<= 1; e -= 1; } (sign << 31) | (e << 23) | ((m & 0x3ff) << 13) },
        31 => (sign << 31) | (0xff << 23) | (mantissa << 13),
        _ => (sign << 31) | ((exp + 112) << 23) | (mantissa << 13),
    };
    f32::from_bits(fbits) as f64
}

fn dtype_width(dtype: &str) -> Option<u8> { match dtype { "F64" | "I64" | "U64" => Some(8), "F32" | "I32" | "U32" => Some(4), "F16" | "BF16" | "I16" | "U16" => Some(2), "I8" | "U8" => Some(1), _ => None } }
fn shard_path(root: &Path, shard: &str) -> PathBuf { if root.is_dir() { root.join(shard) } else { root.to_path_buf() } }
fn invalid(message: impl Into<String>) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message.into()) }

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture_dir(label: &str) -> PathBuf { let id = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(); let p = std::env::temp_dir().join(format!("tensor-delta-{label}-{id}")); std::fs::create_dir_all(&p).unwrap(); p }
    fn write_shard(path: &Path, tensors: &[(&str, &[u64], &str, Vec<u8>)]) {
        let mut header = BTreeMap::<String, serde_json::Value>::new(); let mut payload: Vec<u8> = Vec::new();
        for (name, shape, dtype, bytes) in tensors { let start = payload.len() as u64; payload.extend(bytes); let end = payload.len() as u64; header.insert((*name).to_owned(), serde_json::json!({"dtype": dtype, "shape": shape, "data_offsets": [start, end]})); }
        let mut encoded = serde_json::to_vec(&header).unwrap(); while !encoded.len().is_multiple_of(8) { encoded.push(b' '); }
        let mut out = Vec::new(); out.extend_from_slice(&(encoded.len() as u64).to_le_bytes()); out.extend(encoded); out.extend(payload); std::fs::write(path, out).unwrap();
    }
    #[test]
    fn compares_multi_shard_inventory_and_bounded_values() {
        let a = fixture_dir("a"); let b = fixture_dir("b");
        write_shard(&a.join("model-1.safetensors"), &[("stable", &[3], "F32", [1f32, 2., 3.].into_iter().flat_map(f32::to_le_bytes).collect()), ("renamed_old", &[1], "F32", 4f32.to_le_bytes().to_vec())]);
        write_shard(&a.join("model-2.safetensors"), &[("reshape", &[2], "F32", [8f32, 9.].into_iter().flat_map(f32::to_le_bytes).collect())]);
        write_shard(&b.join("model-1.safetensors"), &[("stable", &[3], "F32", [1f32, 2.5, 3.].into_iter().flat_map(f32::to_le_bytes).collect()), ("renamed_new", &[1], "F32", 4f32.to_le_bytes().to_vec())]);
        write_shard(&b.join("model-2.safetensors"), &[("reshape", &[1, 2], "F32", [8f32, 9.].into_iter().flat_map(f32::to_le_bytes).collect())]);
        let r = compare(&a, &b, &CompareOptions { sample_values: true, sample_count: 3, sample_budget_bytes: 24, absolute_tolerance: 0.0, relative_tolerance: 0.0 }).unwrap();
        let statuses: BTreeMap<_, _> = r.findings.iter().map(|f| (f.name.as_str(), f.status.as_str())).collect();
        assert_eq!(statuses["stable"], "values_changed"); assert_eq!(statuses["reshape"], "reshaped"); assert_eq!(statuses["renamed_old"], "missing"); assert_eq!(statuses["renamed_new"], "added");
        assert_eq!(r.findings.iter().find(|f| f.name == "stable").unwrap().changed_values, 1);
        std::fs::remove_dir_all(a).unwrap(); std::fs::remove_dir_all(b).unwrap();
    }
}
