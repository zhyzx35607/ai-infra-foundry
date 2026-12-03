use serde::{Deserialize, Serialize};
use std::io::Read;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_manifest_bytes: usize,
    pub max_accesses: usize,
    pub max_rank: usize,
    pub max_threads_per_block: usize,
    pub max_programs: usize,
    pub max_tensor_elements: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_manifest_bytes: 1_048_576,
            max_accesses: 128,
            max_rank: 8,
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
    #[serde(default)]
    pub lane_mask: Option<Vec<bool>>,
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
    pub warps: usize,
    pub threads_per_warp: usize,
    pub block_dims: [usize; 3],
    pub grid_dims: [usize; 3],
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
    let byte_limit = u64::try_from(limits.max_manifest_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    reader
        .take(byte_limit)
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
    let launches = u64::try_from(manifest.kernel.launches)
        .map_err(|_| "launch count exceeds the supported integer range".to_string())?;
    let total_programs = programs
        .checked_mul(launches)
        .ok_or_else(|| "total program count overflows".to_string())?;
    let mut access_reports = Vec::with_capacity(manifest.accesses.len());
    let mut global_bytes = 0u64;
    for access in &manifest.accesses {
        let report = analyze_access(access, manifest, threads, total_programs)?;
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
    let mut diagnostics = vec![format!(
        "{} launch(es) are modeled, representing {} launch-overhead event(s)",
        launches, launches
    )];
    for access in &access_reports {
        if access.active_elements_per_program == 0 {
            diagnostics.push(format!(
                "access {} has no active lanes in the modeled tensor range",
                access.name
            ));
        } else if access.efficiency < 1.0 {
            diagnostics.push(format!(
                "access {} uses {:.1}% of transferred sector bytes; inspect its lane mask, base offset, and strides",
                access.name,
                access.efficiency * 100.0
            ));
        }
    }
    Ok(Report {
        kernel: manifest.kernel.name.clone(),
        launches,
        warps: manifest.kernel.warps,
        threads_per_warp: manifest.kernel.threads_per_warp,
        block_dims: manifest.kernel.block_dims,
        grid_dims: manifest.kernel.grid_dims,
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
        diagnostics,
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
    if manifest.kernel.block_dims.contains(&0) {
        return Err("kernel.block_dims values must be greater than zero".into());
    }
    if manifest.kernel.grid_dims.contains(&0) {
        return Err("kernel.grid_dims values must be greater than zero".into());
    }
    let threads = product(manifest.kernel.block_dims)?;
    let expected = manifest
        .kernel
        .warps
        .checked_mul(manifest.kernel.threads_per_warp)
        .ok_or_else(|| "warp thread count overflows".to_string())?;
    let expected = u64::try_from(expected)
        .map_err(|_| "warp thread count exceeds the supported integer range".to_string())?;
    if manifest.kernel.warps == 0 || threads != expected {
        return Err(format!(
            "block_dims contain {threads} threads but warps × threads_per_warp is {expected}"
        ));
    }
    let max_threads = u64::try_from(limits.max_threads_per_block).unwrap_or(u64::MAX);
    if threads > max_threads {
        return Err(format!(
            "block has {threads} threads, exceeding limit {}",
            limits.max_threads_per_block
        ));
    }
    let programs = product(manifest.kernel.grid_dims)?;
    let launches = u64::try_from(manifest.kernel.launches)
        .map_err(|_| "launch count exceeds the supported integer range".to_string())?;
    let total_programs = programs
        .checked_mul(launches)
        .ok_or_else(|| "total program count overflows".to_string())?;
    let max_programs = u64::try_from(limits.max_programs).unwrap_or(u64::MAX);
    if total_programs > max_programs {
        return Err(format!(
            "all launches model {total_programs} programs, exceeding limit {}",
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
        if access.shape.len() > limits.max_rank {
            return Err(format!(
                "access {} has rank {}, exceeding limit {}",
                access.name,
                access.shape.len(),
                limits.max_rank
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
        let max_tensor_elements = u64::try_from(limits.max_tensor_elements).unwrap_or(u64::MAX);
        if elements > max_tensor_elements {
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
        if access.active_lanes.is_some() && access.lane_mask.is_some() {
            return Err(format!(
                "access {} cannot specify both active_lanes and lane_mask",
                access.name
            ));
        }
        if let Some(mask) = &access.lane_mask {
            if mask.len() != manifest.kernel.threads_per_warp {
                return Err(format!(
                    "access {} lane_mask must contain exactly {} entries",
                    access.name, manifest.kernel.threads_per_warp
                ));
            }
        }
    }
    Ok(())
}

fn analyze_access(
    access: &Access,
    manifest: &Manifest,
    threads: u64,
    total_programs: u64,
) -> Result<AccessReport, String> {
    let mut transactions_one_program = 0u64;
    let mut active_elements = 0u64;
    let mut useful_bytes_one_program = 0u64;
    let warp = manifest.kernel.threads_per_warp as u64;
    let tensor_elements = access.shape.iter().product::<u64>();
    for warp_start in (0..threads).step_by(warp as usize) {
        let mut segments = std::collections::BTreeSet::new();
        let mut byte_ranges = Vec::new();
        for lane in 0..warp {
            let lane_is_active = match &access.lane_mask {
                Some(mask) => mask[lane as usize],
                None => lane < access.active_lanes.unwrap_or(warp as usize) as u64,
            };
            if !lane_is_active {
                continue;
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
            let end_exclusive = address
                .checked_add(access.element_bytes)
                .ok_or_else(|| "access address overflows".to_string())?;
            let last_segment = (end_exclusive - 1) / manifest.transaction_bytes;
            for segment in first_segment..=last_segment {
                segments.insert(segment);
            }
            byte_ranges.push((address, end_exclusive));
            active_elements += 1;
        }
        transactions_one_program = transactions_one_program
            .checked_add(segments.len() as u64)
            .ok_or_else(|| "transaction count overflows".to_string())?;
        byte_ranges.sort_unstable_by_key(|range| range.0);
        let mut ranges = byte_ranges.into_iter();
        if let Some((mut current_start, mut current_end)) = ranges.next() {
            for (start, end) in ranges {
                if start <= current_end {
                    current_end = current_end.max(end);
                } else {
                    useful_bytes_one_program = useful_bytes_one_program
                        .checked_add(current_end - current_start)
                        .ok_or_else(|| "useful byte estimate overflows".to_string())?;
                    current_start = start;
                    current_end = end;
                }
            }
            useful_bytes_one_program = useful_bytes_one_program
                .checked_add(current_end - current_start)
                .ok_or_else(|| "useful byte estimate overflows".to_string())?;
        }
    }
    let transactions = transactions_one_program
        .checked_mul(total_programs)
        .ok_or_else(|| "transaction count overflows".to_string())?;
    let transferred = transactions
        .checked_mul(manifest.transaction_bytes)
        .ok_or_else(|| "transferred byte estimate overflows".to_string())?;
    let useful = useful_bytes_one_program
        .checked_mul(total_programs)
        .ok_or_else(|| "useful byte estimate overflows".to_string())?;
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
        .try_fold(1u64, |acc, dim| {
            let dim = u64::try_from(dim).ok()?;
            acc.checked_mul(dim)
        })
        .ok_or_else(|| "dimension product overflows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_WARP: &str = r#"{"version":1,"transaction_bytes":32,"kernel":{"name":"k","warps":1,"threads_per_warp":32,"block_dims":[32,1,1],"grid_dims":[1,1,1],"launches":1,"flops_per_program":64},"accesses":[{"name":"a","kind":"read","element_bytes":4,"base_offset_bytes":0,"shape":[32],"strides":[0]}]}"#;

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

    #[test]
    fn repeating_lane_mask_and_broadcast_bytes_are_accounted_per_warp() {
        let masked = ONE_WARP.replace(
            r#""strides":[0]}"#,
            r#""strides":[0],"lane_mask":[true,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,false,true]}"#,
        );
        let report = analyze_reader(masked.as_bytes(), &Limits::default()).unwrap();
        let access = &report.accesses[0];
        assert_eq!(access.active_elements_per_program, 2);
        assert_eq!(access.useful_bytes, 4);
        assert_eq!(access.transactions_per_program, 1);
        assert_eq!(access.efficiency, 0.125);
    }

    #[test]
    fn rejects_zero_grid_dimensions_and_tensor_rank_above_limit() {
        let zero_grid = ONE_WARP.replace(r#""grid_dims":[1,1,1]"#, r#""grid_dims":[0,1,1]"#);
        assert!(analyze_reader(zero_grid.as_bytes(), &Limits::default())
            .unwrap_err()
            .contains("kernel.grid_dims"));

        let high_rank = ONE_WARP.replace(
            r#""shape":[32],"strides":[0]"#,
            r#""shape":[1,1,1,1,1,1,1,1,1],"strides":[0,0,0,0,0,0,0,0,0]"#,
        );
        assert!(analyze_reader(high_rank.as_bytes(), &Limits::default())
            .unwrap_err()
            .contains("exceeding limit 8"));
    }
}
