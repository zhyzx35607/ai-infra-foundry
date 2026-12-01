use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use thiserror::Error;

const MAX_HEADER_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid safetensors header: {0}")]
    Header(String),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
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
pub struct Artifact {
    pub path: PathBuf,
    pub tensors: BTreeMap<String, TensorInfo>,
    pub data_offset: u64,
}

fn width(dtype: &str) -> Option<usize> {
    match dtype {
        "BOOL" | "I8" | "U8" => Some(1),
        "I16" | "U16" | "F16" | "BF16" => Some(2),
        "I32" | "U32" | "F32" => Some(4),
        "I64" | "U64" | "F64" => Some(8),
        _ => None,
    }
}

#[derive(Deserialize)]
struct RawTensor {
    dtype: String,
    shape: Vec<u64>,
    data_offsets: [u64; 2],
}

pub fn open_artifact(path: impl AsRef<Path>) -> Result<Artifact, Error> {
    let path = path.as_ref().to_path_buf();
    let mut file = File::open(&path)?;
    let file_len = file.metadata()?.len();
    let mut length = [0; 8];
    file.read_exact(&mut length)?;
    let header_len = u64::from_le_bytes(length);
    if header_len == 0
        || header_len > MAX_HEADER_BYTES
        || header_len.checked_add(8).is_none_or(|end| end > file_len)
    {
        return Err(Error::Header(format!("invalid header length {header_len}")));
    }
    let mut header =
        vec![0; usize::try_from(header_len).map_err(|_| Error::Header("header too large".into()))?];
    file.read_exact(&mut header)?;
    let raw: BTreeMap<String, serde_json::Value> = serde_json::from_slice(&header)?;
    let data_offset = 8 + header_len;
    let data_len = file_len - data_offset;
    let mut tensors = BTreeMap::new();
    let mut ranges = Vec::new();
    for (name, value) in raw {
        if name == "__metadata__" {
            continue;
        }
        let desc: RawTensor = serde_json::from_value(value)?;
        let size = width(&desc.dtype)
            .ok_or_else(|| Error::Header(format!("unsupported dtype {} for {name}", desc.dtype)))?
            as u64;
        let elements = desc
            .shape
            .iter()
            .try_fold(1_u64, |n, d| n.checked_mul(*d))
            .ok_or_else(|| Error::Header(format!("shape overflow for {name}")))?;
        let [start, end] = desc.data_offsets;
        if start > end
            || end > data_len
            || end - start
                != elements
                    .checked_mul(size)
                    .ok_or_else(|| Error::Header(format!("byte size overflow for {name}")))?
        {
            return Err(Error::Header(format!(
                "invalid offsets or byte length for {name}"
            )));
        }
        if start != end {
            ranges.push((start, end, name.clone()));
        }
        tensors.insert(
            name.clone(),
            TensorInfo {
                name,
                dtype: desc.dtype,
                shape: desc.shape,
                start,
                end,
            },
        );
    }
    ranges.sort_unstable_by_key(|range| range.0);
    let mut expected_start = 0;
    for pair in ranges.windows(2) {
        if pair[0].0 != expected_start || pair[0].1 != pair[1].0 {
            return Err(Error::Header(format!(
                "non-contiguous or overlapping tensor data near {}",
                pair[1].2
            )));
        }
        expected_start = pair[1].0;
    }
    if let Some(last) = ranges.last() {
        if last.0 != expected_start || last.1 != data_len {
            return Err(Error::Header(format!(
                "tensor payload ends at {}, file data ends at {data_len}",
                last.1
            )));
        }
    } else if data_len != 0 {
        return Err(Error::Header("unreferenced tensor payload bytes".into()));
    }
    Ok(Artifact {
        path,
        tensors,
        data_offset,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Stats {
    pub elements: u64,
    pub max_absolute_error: f64,
    pub mean_absolute_error: f64,
    pub max_relative_error: f64,
    pub changed_elements: u64,
    pub changed_fraction: f64,
    pub min_before: Option<f64>,
    pub max_before: Option<f64>,
    pub min_after: Option<f64>,
    pub max_after: Option<f64>,
    pub non_finite_values: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TensorReport {
    pub name: String,
    pub status: String,
    pub dtype_before: Option<String>,
    pub dtype_after: Option<String>,
    pub shape_before: Option<Vec<u64>>,
    pub shape_after: Option<Vec<u64>>,
    pub stats: Option<Stats>,
    pub diagnostic: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub before: String,
    pub after: String,
    pub tensors: Vec<TensorReport>,
    pub missing: Vec<String>,
    pub added: Vec<String>,
    pub bytes_read: u64,
    pub memory_limit_bytes: u64,
    pub max_elements: u64,
}
#[derive(Clone, Debug)]
pub struct Options {
    pub memory_limit_bytes: u64,
    pub max_elements: u64,
    pub filter: Option<String>,
    pub absolute_tolerance: f64,
    pub relative_tolerance: f64,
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

fn decode(bytes: &[u8], dtype: &str) -> f64 {
    match dtype {
        "BOOL" | "U8" => bytes[0] as f64,
        "I8" => (bytes[0] as i8) as f64,
        "U16" => u16::from_le_bytes(bytes.try_into().unwrap()) as f64,
        "I16" => i16::from_le_bytes(bytes.try_into().unwrap()) as f64,
        "F16" => half_to_f32(u16::from_le_bytes(bytes.try_into().unwrap())) as f64,
        "BF16" => {
            f32::from_bits((u16::from_le_bytes(bytes.try_into().unwrap()) as u32) << 16) as f64
        }
        "U32" => u32::from_le_bytes(bytes.try_into().unwrap()) as f64,
        "I32" => i32::from_le_bytes(bytes.try_into().unwrap()) as f64,
        "F32" => f32::from_le_bytes(bytes.try_into().unwrap()) as f64,
        "U64" => u64::from_le_bytes(bytes.try_into().unwrap()) as f64,
        "I64" => i64::from_le_bytes(bytes.try_into().unwrap()) as f64,
        "F64" => f64::from_le_bytes(bytes.try_into().unwrap()),
        _ => unreachable!(),
    }
}

fn scan_pair(
    a: &Artifact,
    b: &Artifact,
    left: &TensorInfo,
    right: &TensorInfo,
    options: &Options,
    budget: &mut u64,
) -> Result<Option<Stats>, Error> {
    let count = left.elements();
    let width = width(&left.dtype).unwrap() as u64;
    let block_elements = (options.memory_limit_bytes / (2 * width)).clamp(1, 16_384);
    let mut fa = File::open(&a.path)?;
    let mut fb = File::open(&b.path)?;
    let mut remaining = count;
    let mut index = 0_u64;
    let mut sum = 0.0;
    let mut max_abs: f64 = 0.0;
    let mut max_rel: f64 = 0.0;
    let mut changed = 0;
    let mut non_finite = 0;
    let (mut min_a, mut max_a, mut min_b, mut max_b) =
        (None::<f64>, None::<f64>, None::<f64>, None::<f64>);
    while remaining > 0 {
        let n = remaining.min(block_elements);
        let bytes_len =
            usize::try_from(n * width).map_err(|_| Error::Header("block size overflow".into()))?;
        let mut ab = vec![0; bytes_len];
        let mut bb = vec![0; bytes_len];
        fa.seek(SeekFrom::Start(a.data_offset + left.start + index * width))?;
        fb.seek(SeekFrom::Start(b.data_offset + right.start + index * width))?;
        fa.read_exact(&mut ab)?;
        fb.read_exact(&mut bb)?;
        for (avb, bvb) in ab
            .chunks_exact(width as usize)
            .zip(bb.chunks_exact(width as usize))
        {
            let av = decode(avb, &left.dtype);
            let bv = decode(bvb, &right.dtype);
            if !av.is_finite() || !bv.is_finite() {
                non_finite += 1;
                continue;
            }
            min_a = Some(min_a.map_or(av, |v| v.min(av)));
            max_a = Some(max_a.map_or(av, |v| v.max(av)));
            min_b = Some(min_b.map_or(bv, |v| v.min(bv)));
            max_b = Some(max_b.map_or(bv, |v| v.max(bv)));
            let abs = (av - bv).abs();
            let rel = abs / av.abs().max(f64::MIN_POSITIVE);
            sum += abs;
            max_abs = max_abs.max(abs);
            max_rel = max_rel.max(rel);
            if abs > options.absolute_tolerance && rel > options.relative_tolerance {
                changed += 1;
            }
        }
        remaining -= n;
        index += n;
        *budget += n * width * 2;
    }
    let finite = count - non_finite;
    Ok(Some(Stats {
        elements: count,
        max_absolute_error: max_abs,
        mean_absolute_error: sum / finite.max(1) as f64,
        max_relative_error: max_rel,
        changed_elements: changed,
        changed_fraction: changed as f64 / count.max(1) as f64,
        min_before: min_a,
        max_before: max_a,
        min_after: min_b,
        max_after: max_b,
        non_finite_values: non_finite,
    }))
}

pub fn compare(a: &Artifact, b: &Artifact, options: &Options) -> Result<Report, Error> {
    let mut missing: BTreeSet<_> = a.tensors.keys().cloned().collect();
    let mut added: BTreeSet<_> = b.tensors.keys().cloned().collect();
    let mut names = BTreeSet::new();
    names.extend(a.tensors.keys().cloned());
    names.extend(b.tensors.keys().cloned());
    if let Some(filter) = &options.filter {
        names.retain(|name| name.contains(filter));
        missing.retain(|name| name.contains(filter));
        added.retain(|name| name.contains(filter));
    }
    let mut tensors = Vec::new();
    let mut bytes_read = 0;
    for name in names {
        match (a.tensors.get(&name), b.tensors.get(&name)) {
            (Some(left), Some(right)) => {
                missing.remove(&name);
                added.remove(&name);
                let base = (
                    Some(left.dtype.clone()),
                    Some(right.dtype.clone()),
                    Some(left.shape.clone()),
                    Some(right.shape.clone()),
                );
                if left.shape != right.shape || left.dtype != right.dtype {
                    tensors.push(TensorReport {
                        name,
                        status: "incompatible".into(),
                        dtype_before: base.0,
                        dtype_after: base.1,
                        shape_before: base.2,
                        shape_after: base.3,
                        stats: None,
                        diagnostic: Some("shape or dtype differs".into()),
                    });
                } else if left.elements() > options.max_elements {
                    tensors.push(TensorReport {
                        name,
                        status: "limit_exceeded".into(),
                        dtype_before: base.0,
                        dtype_after: base.1,
                        shape_before: base.2,
                        shape_after: base.3,
                        stats: None,
                        diagnostic: Some(format!(
                            "tensor has {} elements, limit is {}",
                            left.elements(),
                            options.max_elements
                        )),
                    });
                } else if left.bytes().saturating_mul(2) > options.memory_limit_bytes {
                    tensors.push(TensorReport {
                        name,
                        status: "limit_exceeded".into(),
                        dtype_before: base.0,
                        dtype_after: base.1,
                        shape_before: base.2,
                        shape_after: base.3,
                        stats: None,
                        diagnostic: Some("single-element pair exceeds memory limit".into()),
                    });
                } else {
                    let stats = scan_pair(a, b, left, right, options, &mut bytes_read)?;
                    let status = if stats.as_ref().is_some_and(|s| s.non_finite_values > 0) {
                        "non_finite"
                    } else {
                        "compared"
                    };
                    tensors.push(TensorReport {
                        name,
                        status: status.into(),
                        dtype_before: base.0,
                        dtype_after: base.1,
                        shape_before: base.2,
                        shape_after: base.3,
                        stats,
                        diagnostic: None,
                    });
                }
            }
            (Some(left), None) => {
                missing.remove(&name);
                tensors.push(TensorReport {
                    name,
                    status: "missing_after".into(),
                    dtype_before: Some(left.dtype.clone()),
                    dtype_after: None,
                    shape_before: Some(left.shape.clone()),
                    shape_after: None,
                    stats: None,
                    diagnostic: None,
                });
            }
            (None, Some(right)) => {
                added.remove(&name);
                tensors.push(TensorReport {
                    name,
                    status: "added_after".into(),
                    dtype_before: None,
                    dtype_after: Some(right.dtype.clone()),
                    shape_before: None,
                    shape_after: Some(right.shape.clone()),
                    stats: None,
                    diagnostic: None,
                });
            }
            (None, None) => unreachable!(),
        }
    }
    Ok(Report {
        before: a.path.display().to_string(),
        after: b.path.display().to_string(),
        tensors,
        missing: missing.into_iter().collect(),
        added: added.into_iter().collect(),
        bytes_read,
        memory_limit_bytes: options.memory_limit_bytes,
        max_elements: options.max_elements,
    })
}
