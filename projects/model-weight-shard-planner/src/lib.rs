use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};

pub const INVENTORY_VERSION: u32 = 1;
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryHeader {
    pub schema_version: u32,
    pub alignment_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TensorRecord {
    pub name: String,
    pub dimensions: Vec<u64>,
    pub dtype: String,
}

#[derive(Clone, Debug)]
pub struct Tensor {
    pub name: String,
    pub dimensions: Vec<u64>,
    pub dtype: String,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Sequential,
    Balanced,
}

#[derive(Clone, Debug, Serialize)]
pub struct Placement {
    pub name: String,
    pub shard: u64,
    pub offset: u64,
    pub length: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Shard {
    pub id: u64,
    pub used_bytes: u64,
    pub capacity_bytes: u64,
    pub wasted_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostics {
    pub tensor_count: u64,
    pub total_tensor_bytes: u64,
    pub padding_bytes: u64,
    pub wasted_capacity_bytes: u64,
    pub shard_skew_bytes: u64,
    pub estimated_index_bytes: u64,
    pub oversized_tensors: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub strategy: Strategy,
    pub shard_limit_bytes: u64,
    pub shards: Vec<Shard>,
    pub tensors: Vec<Placement>,
    pub diagnostics: Diagnostics,
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
    Overflow,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::Invalid(s) => write!(f, "invalid inventory: {s}"),
            Self::Overflow => write!(f, "size arithmetic overflow"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

pub fn parse_inventory<R: BufRead>(reader: R) -> Result<(InventoryHeader, Vec<Tensor>), Error> {
    let mut lines = reader.lines();
    let header_line = lines
        .next()
        .ok_or_else(|| Error::Invalid("missing version header".into()))??;
    let header: InventoryHeader = serde_json::from_str(&header_line)?;
    if header.schema_version != INVENTORY_VERSION {
        return Err(Error::Invalid(format!(
            "unsupported schema_version {}; expected {INVENTORY_VERSION}",
            header.schema_version
        )));
    }
    if header.alignment_bytes == 0 {
        return Err(Error::Invalid("alignment_bytes must be positive".into()));
    }
    let mut tensors = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    for (index, line) in lines.enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            return Err(Error::Invalid(format!(
                "blank record at line {}",
                index + 2
            )));
        }
        let record: TensorRecord = serde_json::from_str(&line)?;
        if record.name.trim().is_empty() || !names.insert(record.name.clone()) {
            return Err(Error::Invalid(format!(
                "empty or duplicate tensor name {:?}",
                record.name
            )));
        }
        let element_size = dtype_size(&record.dtype)
            .ok_or_else(|| Error::Invalid(format!("unsupported dtype {:?}", record.dtype)))?;
        let elements = record
            .dimensions
            .iter()
            .try_fold(1u64, |n, &d| n.checked_mul(d).ok_or(Error::Overflow))?;
        let bytes = elements.checked_mul(element_size).ok_or(Error::Overflow)?;
        tensors.push(Tensor {
            name: record.name,
            dimensions: record.dimensions,
            dtype: record.dtype,
            bytes,
        });
    }
    Ok((header, tensors))
}

fn dtype_size(dtype: &str) -> Option<u64> {
    match dtype {
        "bool" | "u8" | "i8" | "f8_e4m3" | "f8_e5m2" => Some(1),
        "u16" | "i16" | "f16" | "bf16" => Some(2),
        "u32" | "i32" | "f32" => Some(4),
        "u64" | "i64" | "f64" => Some(8),
        _ => None,
    }
}

fn aligned(value: u64, alignment: u64) -> Result<u64, Error> {
    let rem = value % alignment;
    if rem == 0 {
        Ok(value)
    } else {
        value.checked_add(alignment - rem).ok_or(Error::Overflow)
    }
}

pub fn plan(
    tensors: &[Tensor],
    alignment: u64,
    limit: u64,
    strategy: Strategy,
    index_entry_bytes: u64,
) -> Result<Manifest, Error> {
    if alignment == 0 || limit == 0 {
        return Err(Error::Invalid(
            "alignment and shard limit must be positive".into(),
        ));
    }
    let mut ordered: Vec<usize> = (0..tensors.len()).collect();
    if strategy == Strategy::Balanced {
        ordered.sort_by(|&a, &b| {
            tensors[b]
                .bytes
                .cmp(&tensors[a].bytes)
                .then_with(|| tensors[a].name.cmp(&tensors[b].name))
        });
    }
    let mut sizes: Vec<u64> = Vec::new();
    let mut used: Vec<u64> = Vec::new();
    let mut placements = Vec::with_capacity(tensors.len());
    let mut padding_total = 0u64;
    let mut oversized = Vec::new();
    for idx in ordered {
        let tensor = &tensors[idx];
        if tensor.bytes > limit {
            oversized.push(tensor.name.clone());
            continue;
        }
        let shard = if strategy == Strategy::Sequential {
            let candidate = used
                .last()
                .map(|&u| aligned(u, alignment))
                .transpose()?
                .unwrap_or(0);
            if used.is_empty()
                || candidate.checked_add(tensor.bytes).ok_or(Error::Overflow)? > limit
            {
                used.push(0);
                sizes.push(0);
                used.len() - 1
            } else {
                used.len() - 1
            }
        } else {
            let mut choice = None;
            for (i, &u) in used.iter().enumerate() {
                let start = aligned(u, alignment)?;
                if start.checked_add(tensor.bytes).ok_or(Error::Overflow)? <= limit {
                    choice = Some((i, start));
                    break;
                }
            }
            if let Some((i, _)) = choice {
                i
            } else {
                used.push(0);
                sizes.push(0);
                used.len() - 1
            }
        };
        let offset = aligned(used[shard], alignment)?;
        let padding = offset.checked_sub(used[shard]).ok_or(Error::Overflow)?;
        let end = offset.checked_add(tensor.bytes).ok_or(Error::Overflow)?;
        if end > limit {
            return Err(Error::Invalid(format!(
                "tensor {:?} cannot fit in shard limit",
                tensor.name
            )));
        }
        padding_total = padding_total.checked_add(padding).ok_or(Error::Overflow)?;
        used[shard] = end;
        placements.push(Placement {
            name: tensor.name.clone(),
            shard: shard as u64,
            offset,
            length: tensor.bytes,
        });
    }
    placements.sort_by(|a, b| a.name.cmp(&b.name));
    let shards: Vec<Shard> = used
        .iter()
        .enumerate()
        .map(|(i, &u)| Shard {
            id: i as u64,
            used_bytes: u,
            capacity_bytes: limit,
            wasted_bytes: limit - u,
        })
        .collect();
    let total_tensor_bytes = tensors
        .iter()
        .filter(|t| !oversized.contains(&t.name))
        .try_fold(0u64, |s, t| s.checked_add(t.bytes).ok_or(Error::Overflow))?;
    let wasted = shards.iter().try_fold(0u64, |s, x| {
        s.checked_add(x.wasted_bytes).ok_or(Error::Overflow)
    })?;
    let max = used.iter().copied().max().unwrap_or(0);
    let min = used.iter().copied().min().unwrap_or(0);
    let skew = max.checked_sub(min).ok_or(Error::Overflow)?;
    let entries = u64::try_from(placements.len()).map_err(|_| Error::Overflow)?;
    let estimated_index_bytes = entries
        .checked_mul(index_entry_bytes)
        .ok_or(Error::Overflow)?;
    Ok(Manifest {
        schema_version: MANIFEST_VERSION,
        strategy,
        shard_limit_bytes: limit,
        shards,
        tensors: placements,
        diagnostics: Diagnostics {
            tensor_count: entries,
            total_tensor_bytes,
            padding_bytes: padding_total,
            wasted_capacity_bytes: wasted,
            shard_skew_bytes: skew,
            estimated_index_bytes,
            oversized_tensors: oversized,
        },
    })
}

pub fn write_json<W: Write>(manifest: &Manifest, mut writer: W) -> Result<(), Error> {
    serde_json::to_writer_pretty(&mut writer, manifest)?;
    writer.write_all(b"\n")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inventory(body: &str) -> Result<(InventoryHeader, Vec<Tensor>), Error> {
        parse_inventory(body.as_bytes())
    }
    #[test]
    fn parses_zero_dimensions_and_checks_overflow() {
        let (_, ts)=inventory("{\"schema_version\":1,\"alignment_bytes\":8}\n{\"name\":\"z\",\"dimensions\":[0,8],\"dtype\":\"f16\"}\n").unwrap();
        assert_eq!(ts[0].bytes, 0);
        assert!(matches!(inventory("{\"schema_version\":1,\"alignment_bytes\":1}\n{\"name\":\"x\",\"dimensions\":[18446744073709551615,2],\"dtype\":\"f32\"}\n"),Err(Error::Overflow)));
    }
    #[test]
    fn exact_fit_alignment_oversize_and_reproducible_manifest() {
        let (_,ts)=inventory("{\"schema_version\":1,\"alignment_bytes\":4}\n{\"name\":\"b\",\"dimensions\":[2],\"dtype\":\"u8\"}\n{\"name\":\"a\",\"dimensions\":[4],\"dtype\":\"u8\"}\n{\"name\":\"large\",\"dimensions\":[9],\"dtype\":\"u8\"}\n").unwrap();
        let a = plan(&ts, 4, 8, Strategy::Sequential, 12).unwrap();
        let b = plan(&ts, 4, 8, Strategy::Sequential, 12).unwrap();
        let mut x = Vec::new();
        let mut y = Vec::new();
        write_json(&a, &mut x).unwrap();
        write_json(&b, &mut y).unwrap();
        assert_eq!(x, y);
        assert_eq!(a.shards.len(), 1);
        assert_eq!(a.shards[0].used_bytes, 8);
        assert_eq!(a.diagnostics.oversized_tensors, vec!["large"]);
        assert_eq!(a.tensors.iter().find(|p| p.name == "b").unwrap().offset, 0);
        assert_eq!(a.tensors.iter().find(|p| p.name == "a").unwrap().offset, 4);
    }
    #[test]
    fn balanced_is_deterministic_and_respects_limit() {
        let (_,ts)=inventory("{\"schema_version\":1,\"alignment_bytes\":1}\n{\"name\":\"a\",\"dimensions\":[6],\"dtype\":\"u8\"}\n{\"name\":\"b\",\"dimensions\":[4],\"dtype\":\"u8\"}\n{\"name\":\"c\",\"dimensions\":[4],\"dtype\":\"u8\"}\n").unwrap();
        let m = plan(&ts, 1, 8, Strategy::Balanced, 16).unwrap();
        assert_eq!(m.shards.len(), 2);
        assert!(m.shards.iter().all(|s| s.used_bytes <= 8));
    }
}
