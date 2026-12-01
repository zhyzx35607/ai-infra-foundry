//! Analytical GPU launch and occupancy estimates.
//!
//! Resource allocation is modeled at whole-block granularity. Hardware-specific
//! register and shared-memory allocation quanta can be represented by rounding
//! resource inputs up before analysis when a target requires that detail.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceProfile {
    pub name: String,
    pub sm_count: u32,
    pub warp_size: u32,
    pub max_warps_per_sm: u32,
    pub max_blocks_per_sm: u32,
    pub max_threads_per_block: u32,
    pub max_registers_per_sm: u64,
    pub registers_per_block: u64,
    pub max_shared_memory_per_sm: u64,
    pub shared_memory_per_block: u64,
    pub max_grid_blocks: u64,
}

impl DeviceProfile {
    pub fn validate(&self) -> Result<(), AnalysisError> {
        if self.name.trim().is_empty()
            || self.sm_count == 0
            || self.warp_size == 0
            || self.max_warps_per_sm == 0
            || self.max_blocks_per_sm == 0
            || self.max_threads_per_block == 0
            || self.max_registers_per_sm == 0
            || self.registers_per_block == 0
            || self.max_shared_memory_per_sm == 0
            || self.shared_memory_per_block == 0
            || self.max_grid_blocks == 0
            || u64::from(self.max_threads_per_block)
                > u64::from(self.warp_size) * u64::from(self.max_warps_per_sm)
            || self.registers_per_block > self.max_registers_per_sm
            || self.shared_memory_per_block > self.max_shared_memory_per_sm
        {
            return Err(AnalysisError::InvalidDeviceProfile);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelResources {
    pub name: String,
    pub registers_per_thread: u32,
    pub static_shared_memory_bytes: u64,
    pub dynamic_shared_memory_bytes: u64,
}

impl KernelResources {
    pub fn validate(&self) -> Result<(), AnalysisError> {
        if self.name.trim().is_empty() {
            return Err(AnalysisError::InvalidKernelResources);
        }
        Ok(())
    }

    pub fn shared_memory_bytes(&self) -> Option<u64> {
        self.static_shared_memory_bytes
            .checked_add(self.dynamic_shared_memory_bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchConfig {
    pub threads_per_block: u32,
    pub grid_blocks: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitingResource {
    Warps,
    Registers,
    SharedMemory,
    Blocks,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Occupancy {
    pub threads_per_block: u32,
    pub warps_per_block: u32,
    pub resident_blocks_per_sm: u32,
    pub resident_warps_per_sm: u32,
    pub occupancy: f64,
    pub limiting_resources: Vec<LimitingResource>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub constraint: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LaunchAnalysis {
    pub feasible: bool,
    pub total_blocks: u64,
    pub waves_per_sm: Option<f64>,
    pub occupancy: Occupancy,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisError {
    InvalidDeviceProfile,
    InvalidKernelResources,
    InvalidLaunchConfig,
    ArithmeticOverflow,
}

impl std::fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for AnalysisError {}

/// Estimates resident blocks from per-block resource demand and SM limits.
pub fn calculate_occupancy(
    device: &DeviceProfile,
    kernel: &KernelResources,
    threads_per_block: u32,
) -> Result<Occupancy, AnalysisError> {
    device.validate()?;
    kernel.validate()?;
    if threads_per_block == 0 || threads_per_block > device.max_threads_per_block {
        return Err(AnalysisError::InvalidLaunchConfig);
    }
    let warps_per_block = threads_per_block.div_ceil(device.warp_size);
    let shared_bytes = kernel
        .shared_memory_bytes()
        .ok_or(AnalysisError::ArithmeticOverflow)?;
    let registers_per_block = u64::from(kernel.registers_per_thread)
        .checked_mul(u64::from(threads_per_block))
        .ok_or(AnalysisError::ArithmeticOverflow)?;
    let register_blocks = device
        .max_registers_per_sm
        .checked_div(registers_per_block)
        .and_then(|count| u32::try_from(count).ok())
        .unwrap_or(u32::MAX)
        .min(
            device
                .registers_per_block
                .checked_div(registers_per_block)
                .and_then(|count| u32::try_from(count).ok())
                .unwrap_or(u32::MAX),
        );
    let shared_blocks = device
        .max_shared_memory_per_sm
        .checked_div(shared_bytes)
        .and_then(|count| u32::try_from(count).ok())
        .unwrap_or(u32::MAX)
        .min(
            device
                .shared_memory_per_block
                .checked_div(shared_bytes)
                .and_then(|count| u32::try_from(count).ok())
                .unwrap_or(u32::MAX),
        );
    let limits = [
        (
            LimitingResource::Warps,
            device.max_warps_per_sm / warps_per_block,
        ),
        (LimitingResource::Registers, register_blocks),
        (LimitingResource::SharedMemory, shared_blocks),
        (LimitingResource::Blocks, device.max_blocks_per_sm),
    ];
    let resident_blocks = limits.iter().map(|(_, count)| *count).min().unwrap_or(0);
    let limiting_resources = limits
        .iter()
        .filter_map(|(resource, count)| (*count == resident_blocks).then_some(*resource))
        .collect();
    let resident_warps = resident_blocks.saturating_mul(warps_per_block);
    Ok(Occupancy {
        threads_per_block,
        warps_per_block,
        resident_blocks_per_sm: resident_blocks,
        resident_warps_per_sm: resident_warps,
        occupancy: f64::from(resident_warps) / f64::from(device.max_warps_per_sm),
        limiting_resources,
    })
}

/// Checks hard launch constraints and reports occupancy plus grid-wave estimate.
pub fn analyze_launch(
    device: &DeviceProfile,
    kernel: &KernelResources,
    launch: &LaunchConfig,
) -> Result<LaunchAnalysis, AnalysisError> {
    device.validate()?;
    kernel.validate()?;
    if launch.threads_per_block == 0 || launch.grid_blocks == 0 {
        return Err(AnalysisError::InvalidLaunchConfig);
    }
    let mut occupancy = calculate_occupancy(
        device,
        kernel,
        launch.threads_per_block.min(device.max_threads_per_block),
    )?;
    if launch.threads_per_block > device.max_threads_per_block {
        occupancy.threads_per_block = launch.threads_per_block;
        occupancy.warps_per_block = launch.threads_per_block.div_ceil(device.warp_size);
        occupancy.resident_blocks_per_sm = 0;
        occupancy.resident_warps_per_sm = 0;
        occupancy.occupancy = 0.0;
        occupancy.limiting_resources = vec![LimitingResource::Blocks];
    }
    let shared = kernel
        .shared_memory_bytes()
        .ok_or(AnalysisError::ArithmeticOverflow)?;
    let registers = u64::from(kernel.registers_per_thread)
        .checked_mul(u64::from(launch.threads_per_block))
        .ok_or(AnalysisError::ArithmeticOverflow)?;
    let mut diagnostics = Vec::new();
    let mut add = |code: &str, constraint: &str, message: String| {
        diagnostics.push(Diagnostic {
            code: code.to_string(),
            constraint: constraint.to_string(),
            message,
        });
    };
    if launch.threads_per_block > device.max_threads_per_block {
        add(
            "block_threads_exceeded",
            "max_threads_per_block",
            format!(
                "{} threads per block exceed the device limit of {}; reduce the block size",
                launch.threads_per_block, device.max_threads_per_block
            ),
        );
    }
    if launch.grid_blocks > device.max_grid_blocks {
        add(
            "grid_blocks_exceeded",
            "max_grid_blocks",
            format!(
                "{} grid blocks exceed the device limit of {}; split the workload across launches",
                launch.grid_blocks, device.max_grid_blocks
            ),
        );
    }
    if shared > device.shared_memory_per_block {
        add("block_shared_memory_exceeded", "shared_memory_per_block", format!("kernel requests {shared} shared-memory bytes per block, above the limit of {}; reduce dynamic shared memory or tile size", device.shared_memory_per_block));
    }
    if shared > device.max_shared_memory_per_sm {
        add("sm_shared_memory_exceeded", "max_shared_memory_per_sm", format!("kernel requests {shared} shared-memory bytes, above the per-SM capacity of {}; reduce shared-memory use", device.max_shared_memory_per_sm));
    }
    if registers > device.registers_per_block {
        add("block_registers_exceeded", "registers_per_block", format!("block requires {registers} registers, above the per-block limit of {}; reduce register pressure or block size", device.registers_per_block));
    }
    if registers > device.max_registers_per_sm {
        add("sm_registers_exceeded", "max_registers_per_sm", format!("block requires {registers} registers, above the per-SM capacity of {}; reduce register pressure or block size", device.max_registers_per_sm));
    }
    if occupancy.resident_blocks_per_sm == 0 {
        add("no_resident_block", "sm_resources", "the block cannot fit on an SM with the requested resources; reduce threads, registers, or shared memory".to_string());
    }
    let feasible = diagnostics.is_empty();
    let blocks_per_sm = occupancy.resident_blocks_per_sm;
    let waves_per_sm = if blocks_per_sm == 0 {
        None
    } else {
        Some(
            (launch.grid_blocks as f64 / f64::from(device.sm_count) / f64::from(blocks_per_sm))
                .ceil(),
        )
    };
    Ok(LaunchAnalysis {
        feasible,
        total_blocks: launch.grid_blocks,
        waves_per_sm,
        occupancy,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> DeviceProfile {
        DeviceProfile {
            name: "test-gpu".into(),
            sm_count: 4,
            warp_size: 32,
            max_warps_per_sm: 64,
            max_blocks_per_sm: 16,
            max_threads_per_block: 1024,
            max_registers_per_sm: 65536,
            registers_per_block: 65536,
            max_shared_memory_per_sm: 65536,
            shared_memory_per_block: 49152,
            max_grid_blocks: 1_000_000,
        }
    }

    fn kernel(registers: u32, shared: u64) -> KernelResources {
        KernelResources {
            name: "kernel".into(),
            registers_per_thread: registers,
            static_shared_memory_bytes: 0,
            dynamic_shared_memory_bytes: shared,
        }
    }

    #[test]
    fn occupancy_reports_resource_limit_and_calculates_residency() {
        let result = calculate_occupancy(&device(), &kernel(64, 0), 256).unwrap();
        assert_eq!(result.resident_blocks_per_sm, 4);
        assert_eq!(result.resident_warps_per_sm, 32);
        assert_eq!(result.occupancy, 0.5);
        assert_eq!(result.limiting_resources, vec![LimitingResource::Registers]);
    }

    #[test]
    fn launch_diagnostics_report_grid_and_resource_constraints() {
        let mut gpu = device();
        gpu.max_grid_blocks = 8;
        let result = analyze_launch(
            &gpu,
            &kernel(256, 50_000),
            &LaunchConfig {
                threads_per_block: 256,
                grid_blocks: 9,
            },
        )
        .unwrap();
        assert!(!result.feasible);
        assert!(result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "grid_blocks_exceeded"));
        assert!(result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "block_shared_memory_exceeded"));
    }
}
