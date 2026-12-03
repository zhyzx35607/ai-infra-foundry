use serde::{Deserialize, Serialize};
use std::io::Read;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_manifest_bytes: usize,
    pub max_accesses: usize,
    pub max_threads_per_block: usize,
    pub max_programs: usize,
    pub max_tensor_elements: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_manifest_bytes: 1_048_576,
            max_accesses: 128,
            max_threads_per_block: 1024,
            max_programs: 1_000_000,
            max_tensor_elements: 1_000_000_000,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub transaction_bytes: u64,
    pub kernel: Kernel,
    pub accesses: Vec<Access>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kernel {
    pub name: String,
    pub warps: usize,
    pub threads_per_warp: usize,
    pub block_dims: [usize; 3],
    pub grid_dims: [usize; 3],
    pub launches: usize,
    pub flops_per_program: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub name: String,
    pub kind: AccessKind,
    pub element_bytes: u64,
    pub base_offset_bytes: u64,
    pub shape: Vec<u64>,
    pub strides: Vec<u64>,
    #[serde(default)]
    pub active_lanes: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AccessKind {
    Read,
    Write,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub kernel: String,
    pub launches: u64,
    pub programs_per_launch: u64,
    pub total_programs: u64,
    pub threads_per_block: u64,
    pub transaction_bytes: u64,
    pub estimated_flops: u64,
    pub estimated_global_bytes: u64,
    pub arithmetic_intensity_flops_per_byte: f64,
    pub accesses: Vec<AccessReport>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct AccessReport {
    pub name: String,
    pub kind: AccessKind,
    pub transactions_per_program: u64,
    pub transactions: u64,
    pub active_elements_per_program: u64,
    pub useful_bytes: u64,
    pub transferred_bytes: u64,
    pub efficiency: f64,
}

pub fn analyze_reader<R: Read>(reader: R, limits: &Limits) -> Result<Report, String> {
    let mut bytes = Vec::new();
    reader
        .take((limits.max_manifest_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read manifest: {error}"))?;
    if bytes.len() > limits.max_manifest_bytes {
        return Err(format!(
            "manifest exceeds {} byte limit",
            limits.max_manifest_bytes
        ));
    }
    let manifest: Manifest = serde_json::from_slice(&bytes)
        .map_err(|error| format!("invalid manifest JSON: {error}"))?;
    analyze(&manifest, limits)
}

pub fn analyze(manifest: &Manifest, limits: &Limits) -> Result<Report, String> {
    validate(manifest, limits)?;
    let threads = product(manifest.kernel.block_dims)?;
    let programs = product(manifest.kernel.grid_dims)?;
    let total_programs = programs
        .checked_mul(manifest.kernel.launches as u64)
        .ok_or_else(|| "total program count overflows".to_string())?;
    let mut access_reports = Vec::with_capacity(manifest.accesses.len());
    let mut global_bytes = 0u64;
    for access in &manifest.accesses {
        let report = analyze_access(access, manifest, threads, programs, total_programs)?;
        global_bytes = global_bytes
            .checked_add(report.transferred_bytes)
            .ok_or_else(|| "global byte estimate overflows".to_string())?;
        access_reports.push(report);
    }
    let flops = manifest
        .kernel
        .flops_per_program
        .checked_mul(total_programs)
        .ok_or_else(|| "FLOP estimate overflows".to_string())?;
    Ok(Report {
        kernel: manifest.kernel.name.clone(),
        launches: manifest.kernel.launches as u64,
        programs_per_launch: programs,
        total_programs,
        threads_per_block: threads,
        transaction_bytes: manifest.transaction_bytes,
        estimated_flops: flops,
        estimated_global_bytes: global_bytes,
        arithmetic_intensity_flops_per_byte: if global_bytes == 0 {
            0.0
        } else {
            flops as f64 / global_bytes as f64
        },
        accesses: access_reports,
        diagnostics: vec![format!(
            "{} launches incur fixed launch overhead independent of memory efficiency",
            manifest.kernel.launches
        )],
    })
}

fn validate(manifest: &Manifest, limits: &Limits) -> Result<(), String> {
    if manifest.version != 1 {
        return Err(format!(
            "unsupported manifest version {}; expected 1",
            manifest.version
        ));
    }
    if manifest.transaction_bytes == 0 || manifest.transaction_bytes > 4096 {
        return Err("transaction_bytes must be between 1 and 4096".into());
    }
    if manifest.kernel.name.trim().is_empty() {
        return Err("kernel.name must not be empty".into());
    }
    if manifest.kernel.threads_per_warp == 0 || manifest.kernel.threads_per_warp > 128 {
        return Err("kernel.threads_per_warp must be between 1 and 128".into());
    }
    let threads = product(manifest.kernel.block_dims)?;
    let expected = manifest
        .kernel
        .warps
        .checked_mul(manifest.kernel.threads_per_warp)
        .ok_or_else(|| "warp thread count overflows".to_string())? as u64;
    if manifest.kernel.warps == 0 || threads != expected {
        return Err(format!(
            "block_dims contain {threads} threads but warps × threads_per_warp is {expected}"
        ));
    }
    if threads as usize > limits.max_threads_per_block {
        return Err(format!(
            "block has {threads} threads, exceeding limit {}",
            limits.max_threads_per_block
        ));
    }
    let programs = product(manifest.kernel.grid_dims)?;
    if programs > limits.max_programs as u64 {
        return Err(format!(
            "grid has {programs} programs, exceeding limit {}",
            limits.max_programs
        ));
    }
    if manifest.kernel.launches == 0 {
        return Err("kernel.launches must be at least 1".into());
    }
    if manifest.accesses.is_empty() || manifest.accesses.len() > limits.max_accesses {
        return Err(format!(
            "access count must be between 1 and {}",
            limits.max_accesses
        ));
    }
    for access in &manifest.accesses {
        if access.name.trim().is_empty() {
            return Err("access.name must not be empty".into());
        }
        if access.element_bytes == 0 || access.element_bytes > manifest.transaction_bytes {
            return Err(format!(
                "access {} element_bytes must be between 1 and transaction_bytes",
                access.name
            ));
        }
        if access.shape.is_empty() || access.shape.len() != access.strides.len() {
            return Err(format!(
                "access {} shape and strides must have the same nonzero rank",
                access.name
            ));
        }
        if access.shape.contains(&0) {
            return Err(format!(
                "access {} dimensions must be greater than zero",
                access.name
            ));
        }
        let elements = access
            .shape
            .iter()
            .try_fold(1u64, |acc, dim| acc.checked_mul(*dim))
            .ok_or_else(|| format!("access {} tensor size overflows", access.name))?;
        if elements > limits.max_tensor_elements as u64 {
            return Err(format!(
                "access {} has {elements} elements, exceeding limit {}",
                access.name, limits.max_tensor_elements
            ));
        }
        if access
            .active_lanes
            .is_some_and(|count| count > manifest.kernel.threads_per_warp)
        {
            return Err(format!(
                "access {} active_lanes exceeds threads_per_warp",
                access.name
            ));
        }
    }
    Ok(())
}

fn analyze_access(
    access: &Access,
    manifest: &Manifest,
    threads: u64,
    programs: u64,
    total_programs: u64,
) -> Result<AccessReport, String> {
    let mut transactions_one_program = 0u64;
    let mut active_elements = 0u64;
    let warp = manifest.kernel.threads_per_warp as u64;
    let tensor_elements = access.shape.iter().product::<u64>();
    for warp_start in (0..threads).step_by(warp as usize) {
        let mut segments = std::collections::BTreeSet::new();
        let warp_index = warp_start / warp;
        for lane in 0..warp {
            if lane >= access.active_lanes.unwrap_or(warp as usize) as u64 {
                break;
            }
            let thread = warp_start + lane;
            if thread >= tensor_elements {
                continue;
            }
            let offset_elements = tensor_offset(thread, &access.shape, &access.strides)?;
            let address = access
                .base_offset_bytes
                .checked_add(
                    offset_elements
                        .checked_mul(access.element_bytes)
                        .ok_or_else(|| "address calculation overflows".to_string())?,
                )
                .ok_or_else(|| "address calculation overflows".to_string())?;
            let first_segment = address / manifest.transaction_bytes;
            let end = address
                .checked_add(access.element_bytes - 1)
                .ok_or_else(|| "access address overflows".to_string())?;
            let last_segment = end / manifest.transaction_bytes;
            for segment in first_segment..=last_segment {
                segments.insert(segment);
            }
            active_elements += 1;
        }
        transactions_one_program = transactions_one_program
            .checked_add(segments.len() as u64)
            .ok_or_else(|| "transaction count overflows".to_string())?;
        let _ = warp_index;
    }
    let transactions = transactions_one_program
        .checked_mul(total_programs)
        .ok_or_else(|| "transaction count overflows".to_string())?;
    let transferred = transactions
        .checked_mul(manifest.transaction_bytes)
        .ok_or_else(|| "transferred byte estimate overflows".to_string())?;
    let useful = active_elements
        .checked_mul(access.element_bytes)
        .and_then(|n| n.checked_mul(total_programs))
        .ok_or_else(|| "useful byte estimate overflows".to_string())?;
    let _ = programs;
    Ok(AccessReport {
        name: access.name.clone(),
        kind: access.kind,
        transactions_per_program: transactions_one_program,
        transactions,
        active_elements_per_program: active_elements,
        useful_bytes: useful,
        transferred_bytes: transferred,
        efficiency: if transferred == 0 {
            0.0
        } else {
            useful as f64 / transferred as f64
        },
    })
}

fn tensor_offset(mut flat: u64, shape: &[u64], strides: &[u64]) -> Result<u64, String> {
    let mut offset = 0u64;
    for axis in (0..shape.len()).rev() {
        let coordinate = flat % shape[axis];
        flat /= shape[axis];
        offset = offset
            .checked_add(
                coordinate
                    .checked_mul(strides[axis])
                    .ok_or_else(|| "tensor stride calculation overflows".to_string())?,
            )
            .ok_or_else(|| "tensor stride calculation overflows".to_string())?;
    }
    Ok(offset)
}

fn product(dims: [usize; 3]) -> Result<u64, String> {
    dims.into_iter()
        .try_fold(1u64, |acc, dim| acc.checked_mul(dim as u64))
        .ok_or_else(|| "dimension product overflows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_coalescing_and_rejects_invalid_versions() {
        let json = br#"{"version":1,"transaction_bytes":32,"kernel":{"name":"k","warps":1,"threads_per_warp":32,"block_dims":[32,1,1],"grid_dims":[1,1,1],"launches":1,"flops_per_program":64},"accesses":[{"name":"contiguous","kind":"read","element_bytes":4,"base_offset_bytes":0,"shape":[32],"strides":[1]}]}"#;
        let report = analyze_reader(&json[..], &Limits::default()).unwrap();
        assert_eq!(report.accesses[0].transactions, 4);
        assert_eq!(report.accesses[0].efficiency, 1.0);
        let invalid = String::from_utf8(json.to_vec())
            .unwrap()
            .replace("\"version\":1", "\"version\":2");
        assert!(analyze_reader(invalid.as_bytes(), &Limits::default())
            .unwrap_err()
            .contains("unsupported manifest version"));
    }
}
