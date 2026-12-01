use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

const MAX_HEADER_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum DiffError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid safetensors header: {0}")]
    Header(String),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported dtype {0}")]
    Dtype(String),
    #[error("invalid fixture: {0}")]
    Fixture(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TensorInfo {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub start: u64,
    pub end: u64,
}

impl TensorInfo {
    pub fn elements(&self) -> u64 {
        self.shape.iter().copied().product()
    }
    pub fn bytes(&self) -> u64 {
        self.end - self.start
    }
}

#[derive(Clone, Debug)]
pub struct Checkpoint {
    pub path: PathBuf,
    pub tensors: BTreeMap<String, TensorInfo>,
    pub data_offset: u64,
}

fn dtype_size(dtype: &str) -> Result<usize, DiffError> {
    match dtype {
        "BOOL" | "I8" | "U8" | "F8_E4M3" | "F8_E5M2" => Ok(1),
        "I16" | "U16" | "F16" | "BF16" => Ok(2),
        "I32" | "U32" | "F32" => Ok(4),
        "I64" | "U64" | "F64" => Ok(8),
        other => Err(DiffError::Dtype(other.to_owned())),
    }
}

#[derive(Deserialize)]
struct RawTensor {
    dtype: String,
    shape: Vec<u64>,
    data_offsets: [u64; 2],
}

pub fn inventory(path: impl AsRef<Path>) -> Result<Checkpoint, DiffError> {
    let path = path.as_ref().to_path_buf();
    let mut file = File::open(&path)?;
    let file_len = file.metadata()?.len();
    let mut length_bytes = [0_u8; 8];
    file.read_exact(&mut length_bytes)?;
    let header_len = u64::from_le_bytes(length_bytes);
    if header_len == 0 || header_len > MAX_HEADER_BYTES || header_len + 8 > file_len {
        return Err(DiffError::Header(format!(
            "invalid header length {header_len}"
        )));
    }
    let mut header = vec![0; header_len as usize];
    file.read_exact(&mut header)?;
    let raw: BTreeMap<String, serde_json::Value> = serde_json::from_slice(&header)?;
    let data_offset = 8 + header_len;
    let data_len = file_len - data_offset;
    let mut tensors = BTreeMap::new();
    for (name, value) in raw {
        if name == "__metadata__" {
            continue;
        }
        let descriptor: RawTensor = serde_json::from_value(value)?;
        let size = dtype_size(&descriptor.dtype)? as u64;
        let elements = descriptor
            .shape
            .iter()
            .try_fold(1_u64, |acc, dim| acc.checked_mul(*dim))
            .ok_or_else(|| DiffError::Header(format!("shape overflow for {name}")))?;
        let (start, end) = (descriptor.data_offsets[0], descriptor.data_offsets[1]);
        if start > end || end > data_len || end - start != elements.saturating_mul(size) {
            return Err(DiffError::Header(format!(
                "invalid offsets or byte length for {name}"
            )));
        }
        tensors.insert(
            name.clone(),
            TensorInfo {
                name,
                dtype: descriptor.dtype,
                shape: descriptor.shape,
                start,
                end,
            },
        );
    }
    Ok(Checkpoint {
        path,
        tensors,
        data_offset,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DeltaSummary {
    pub compared_elements: u64,
    pub sampled: bool,
    pub max_absolute_delta: f64,
    pub mean_absolute_delta: f64,
    pub max_relative_delta: f64,
    pub changed_elements: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TensorChange {
    pub name: String,
    pub before_name: Option<String>,
    pub dtype_before: Option<String>,
    pub dtype_after: Option<String>,
    pub shape_before: Option<Vec<u64>>,
    pub shape_after: Option<Vec<u64>>,
    pub reason: String,
    pub delta: Option<DeltaSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ComparisonReport {
    pub before: String,
    pub after: String,
    pub mode: String,
    pub byte_limit: u64,
    pub bytes_read: u64,
    pub missing: Vec<String>,
    pub added: Vec<String>,
    pub renamed_candidates: Vec<TensorChange>,
    pub changed: Vec<TensorChange>,
}

#[derive(Clone, Copy, Debug)]
pub struct CompareOptions {
    pub sample_elements: Option<u64>,
    pub byte_limit: u64,
    pub absolute_tolerance: f64,
    pub relative_tolerance: f64,
}

fn read_value(file: &mut File, at: u64, dtype: &str) -> Result<f64, DiffError> {
    let width = dtype_size(dtype)?;
    let mut bytes = [0_u8; 8];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut bytes[..width])?;
    Ok(match dtype {
        "F32" => f32::from_le_bytes(bytes[..4].try_into().unwrap()) as f64,
        "F64" => f64::from_le_bytes(bytes),
        "F16" => half_to_f32(u16::from_le_bytes(bytes[..2].try_into().unwrap())) as f64,
        "BF16" => {
            f32::from_bits((u16::from_le_bytes(bytes[..2].try_into().unwrap()) as u32) << 16) as f64
        }
        "I8" => (bytes[0] as i8) as f64,
        "U8" | "BOOL" | "F8_E4M3" | "F8_E5M2" => bytes[0] as f64,
        "I16" => i16::from_le_bytes(bytes[..2].try_into().unwrap()) as f64,
        "U16" => u16::from_le_bytes(bytes[..2].try_into().unwrap()) as f64,
        "I32" => i32::from_le_bytes(bytes[..4].try_into().unwrap()) as f64,
        "U32" => u32::from_le_bytes(bytes[..4].try_into().unwrap()) as f64,
        "I64" => i64::from_le_bytes(bytes) as f64,
        "U64" => u64::from_le_bytes(bytes) as f64,
        other => return Err(DiffError::Dtype(other.to_owned())),
    })
}

fn half_to_f32(value: u16) -> f32 {
    let sign = ((value & 0x8000) as u32) << 16;
    let exponent = ((value >> 10) & 0x1f) as u32;
    let fraction = (value & 0x03ff) as u32;
    let bits = match exponent {
        0 if fraction == 0 => sign,
        0 => {
            let mut frac = fraction;
            let mut exp = 113_u32;
            while frac & 0x400 == 0 {
                frac <<= 1;
                exp -= 1;
            }
            sign | (exp << 23) | ((frac & 0x3ff) << 13)
        }
        31 => sign | 0x7f80_0000 | (fraction << 13),
        _ => sign | ((exponent + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(bits)
}

fn compare_tensor(
    before: &Checkpoint,
    after: &Checkpoint,
    left: &TensorInfo,
    right: &TensorInfo,
    opts: CompareOptions,
    consumed: &mut u64,
) -> Result<Option<DeltaSummary>, DiffError> {
    if left.shape != right.shape || left.dtype != right.dtype {
        return Ok(None);
    }
    let count = left.elements();
    let width = dtype_size(&left.dtype)? as u64;
    let permitted = opts.byte_limit.saturating_sub(*consumed) / (2 * width);
    let requested = opts.sample_elements.unwrap_or(count);
    let compare_count = count.min(requested).min(permitted);
    if compare_count == 0 && count > 0 {
        return Ok(None);
    }
    let sampled = compare_count < count;
    let mut a = File::open(&before.path)?;
    let mut b = File::open(&after.path)?;
    let stride = if sampled && compare_count > 0 {
        count.div_ceil(compare_count)
    } else {
        1
    };
    let mut sum = 0.0;
    let mut max_abs: f64 = 0.0;
    let mut max_rel: f64 = 0.0;
    let mut changed = 0;
    for index in (0..count)
        .step_by(stride as usize)
        .take(compare_count as usize)
    {
        let av = read_value(
            &mut a,
            before.data_offset + left.start + index * width,
            &left.dtype,
        )?;
        let bv = read_value(
            &mut b,
            after.data_offset + right.start + index * width,
            &right.dtype,
        )?;
        let abs = (av - bv).abs();
        let rel = abs / av.abs().max(f64::MIN_POSITIVE);
        sum += abs;
        max_abs = max_abs.max(abs);
        max_rel = max_rel.max(rel);
        if abs > opts.absolute_tolerance && rel > opts.relative_tolerance {
            changed += 1;
        }
    }
    *consumed += compare_count * width * 2;
    Ok(Some(DeltaSummary {
        compared_elements: compare_count,
        sampled,
        max_absolute_delta: max_abs,
        mean_absolute_delta: sum / compare_count.max(1) as f64,
        max_relative_delta: max_rel,
        changed_elements: changed,
    }))
}

pub fn compare(
    before: &Checkpoint,
    after: &Checkpoint,
    opts: CompareOptions,
) -> Result<ComparisonReport, DiffError> {
    let mut missing: BTreeSet<String> = before.tensors.keys().cloned().collect();
    let mut added: BTreeSet<String> = after.tensors.keys().cloned().collect();
    let mut changed = Vec::new();
    let mut bytes_read = 0;
    for (name, left) in &before.tensors {
        if let Some(right) = after.tensors.get(name) {
            missing.remove(name);
            added.remove(name);
            if left.dtype != right.dtype || left.shape != right.shape {
                changed.push(TensorChange {
                    name: name.clone(),
                    before_name: Some(name.clone()),
                    dtype_before: Some(left.dtype.clone()),
                    dtype_after: Some(right.dtype.clone()),
                    shape_before: Some(left.shape.clone()),
                    shape_after: Some(right.shape.clone()),
                    reason: "incompatible dtype or shape".into(),
                    delta: None,
                });
            } else if let Some(delta) =
                compare_tensor(before, after, left, right, opts, &mut bytes_read)?
                && delta.changed_elements > 0
            {
                changed.push(TensorChange {
                    name: name.clone(),
                    before_name: Some(name.clone()),
                    dtype_before: Some(left.dtype.clone()),
                    dtype_after: Some(right.dtype.clone()),
                    shape_before: Some(left.shape.clone()),
                    shape_after: Some(right.shape.clone()),
                    reason: "numeric values changed".into(),
                    delta: Some(delta),
                });
            }
        }
    }
    let mut renamed_candidates = Vec::new();
    let mut matched_missing = BTreeSet::new();
    let mut matched_added = BTreeSet::new();
    let mut candidate_counts = BTreeMap::<String, usize>::new();
    for old in &missing {
        if let Some(left) = before.tensors.get(old) {
            for new in &added {
                let right = &after.tensors[new];
                if left.shape == right.shape
                    && left.dtype == right.dtype
                    && left.bytes() == right.bytes()
                {
                    *candidate_counts.entry(new.clone()).or_default() += 1;
                }
            }
        }
    }
    for old in &missing {
        let Some(left) = before.tensors.get(old) else {
            continue;
        };
        let candidate = added.iter().find(|new| {
            let right = &after.tensors[*new];
            !matched_added.contains(*new)
                && candidate_counts.get(*new) == Some(&1)
                && left.shape == right.shape
                && left.dtype == right.dtype
                && left.bytes() == right.bytes()
        });
        if let Some(new) = candidate {
            renamed_candidates.push(TensorChange {
                name: new.clone(),
                before_name: Some(old.clone()),
                dtype_before: Some(left.dtype.clone()),
                dtype_after: Some(after.tensors[new].dtype.clone()),
                shape_before: Some(left.shape.clone()),
                shape_after: Some(after.tensors[new].shape.clone()),
                reason: "same dtype and shape".into(),
                delta: None,
            });
            matched_missing.insert(old.clone());
            matched_added.insert(new.clone());
        }
    }
    for name in matched_missing {
        missing.remove(&name);
    }
    for name in matched_added {
        added.remove(&name);
    }
    Ok(ComparisonReport {
        before: before.path.display().to_string(),
        after: after.path.display().to_string(),
        mode: if opts.sample_elements.is_some() {
            "sampled"
        } else {
            "full"
        }
        .into(),
        byte_limit: opts.byte_limit,
        bytes_read,
        missing: missing.into_iter().collect(),
        added: added.into_iter().collect(),
        renamed_candidates,
        changed,
    })
}

pub fn human_report(report: &ComparisonReport) -> String {
    let mut out = format!(
        "Checkpoint comparison: {} -> {}\nmode={} bytes_read={} byte_limit={}\n",
        report.before, report.after, report.mode, report.bytes_read, report.byte_limit
    );
    for name in &report.missing {
        out.push_str(&format!("MISSING {name}\n"));
    }
    for name in &report.added {
        out.push_str(&format!("ADDED {name}\n"));
    }
    for tensor in &report.renamed_candidates {
        out.push_str(&format!(
            "RENAMED-CANDIDATE {} -> {} ({})\n",
            tensor.before_name.as_deref().unwrap_or("?"),
            tensor.name,
            tensor.reason
        ));
    }
    for tensor in &report.changed {
        out.push_str(&format!("CHANGED {}: {}", tensor.name, tensor.reason));
        if let Some(delta) = &tensor.delta {
            out.push_str(&format!(
                " max_abs={} mean_abs={} max_rel={} elements={} sampled={}",
                delta.max_absolute_delta,
                delta.mean_absolute_delta,
                delta.max_relative_delta,
                delta.compared_elements,
                delta.sampled
            ));
        }
        out.push('\n');
    }
    out
}

pub fn write_fixture(path: impl AsRef<Path>, variant: u8) -> Result<(), DiffError> {
    let path = path.as_ref();
    let tensors: Vec<(&str, &str, Vec<u64>, Vec<u8>)> = if variant == 0 {
        vec![
            ("layer.weight", "F32", vec![4], floats(&[1., 2., 3., 4.])),
            ("keep", "I32", vec![2], ints(&[9, 10])),
            ("removed", "F32", vec![2], floats(&[5., 6.])),
        ]
    } else {
        vec![
            ("layer.weight", "F32", vec![4], floats(&[1., 2.5, 3., 5.])),
            ("keep", "I32", vec![2], ints(&[9, 10])),
            ("added", "F32", vec![3], floats(&[7., 8., 9.])),
            ("renamed", "F32", vec![2], floats(&[5., 6.])),
        ]
    };
    write_safetensors(path, &tensors)
}

fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn ints(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn write_safetensors(
    path: &Path,
    tensors: &[(&str, &str, Vec<u64>, Vec<u8>)],
) -> Result<(), DiffError> {
    let mut header = BTreeMap::<String, serde_json::Value>::new();
    let mut offset = 0_u64;
    for (name, dtype, shape, data) in tensors {
        let end = offset + data.len() as u64;
        header.insert(
            (*name).into(),
            serde_json::json!({"dtype": dtype, "shape": shape, "data_offsets": [offset, end]}),
        );
        offset = end;
    }
    let mut encoded = serde_json::to_vec(&header)?;
    while encoded.len() % 8 != 0 {
        encoded.push(b' ');
    }
    let mut file = File::create(path)?;
    file.write_all(&(encoded.len() as u64).to_le_bytes())?;
    file.write_all(&encoded)?;
    for (_, _, _, data) in tensors {
        file.write_all(data)?;
    }
    Ok(())
}

pub fn benchmark(count: usize, path: impl AsRef<Path>) -> Result<(u64, u64), DiffError> {
    let path = path.as_ref();
    let mut tensors = Vec::with_capacity(count);
    for index in 0..count {
        tensors.push((format!("tensor_{index:06}"), vec![index as f32; 256]));
    }
    let fixture: Vec<(String, &str, Vec<u64>, Vec<u8>)> = tensors
        .iter()
        .map(|(name, values)| (name.clone(), "F32", vec![256], floats(values)))
        .collect();
    let refs: Vec<(&str, &str, Vec<u64>, Vec<u8>)> = fixture
        .iter()
        .map(|(name, dtype, shape, data)| (name.as_str(), *dtype, shape.clone(), data.clone()))
        .collect();
    write_safetensors(path, &refs)?;
    let checkpoint = inventory(path)?;
    Ok((
        checkpoint.tensors.len() as u64,
        checkpoint.tensors.len() as u64 * 256 * 4,
    ))
}
