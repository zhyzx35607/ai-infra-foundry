use crate::model::{InputConfig, Workload};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstimateError(pub String);

impl fmt::Display for EstimateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for EstimateError {}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceEstimate {
    pub device_id: String,
    pub capacity_bytes: u64,
    pub persistent_bytes: u64,
    pub request_scaled_bytes: u64,
    pub workspace_bytes: u64,
    pub allocator_reserve_bytes: u64,
    pub peak_bytes: u64,
    pub headroom_bytes: i128,
    pub safe: bool,
    pub limiting_component: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EstimateReport {
    pub devices: Vec<DeviceEstimate>,
    pub persistent_bytes: u64,
    pub request_scaled_bytes: u64,
    pub workspace_bytes: u64,
    pub allocator_reserve_bytes: u64,
    pub total_peak_bytes: u64,
    pub total_capacity_bytes: u64,
    pub total_headroom_bytes: i128,
    pub limiting_device_id: Option<String>,
    pub safe: bool,
}

fn checked_add(left: u64, right: u64, context: &str) -> Result<u64, EstimateError> {
    left.checked_add(right)
        .ok_or_else(|| EstimateError(format!("byte count overflow while computing {context}")))
}

fn checked_mul(left: u64, right: u64, context: &str) -> Result<u64, EstimateError> {
    left.checked_mul(right)
        .ok_or_else(|| EstimateError(format!("byte count overflow while computing {context}")))
}

fn workload_request_bytes(workload: &Workload) -> Result<(u64, u64), EstimateError> {
    let shape = &workload.request_shape;
    let activations = shape
        .activation_bytes_per_request()
        .and_then(|bytes| bytes.checked_mul(u64::from(shape.batch_size)))
        .ok_or_else(|| {
            EstimateError("byte count overflow while computing request activations".to_string())
        })?;
    Ok((activations, shape.workspace_bytes_per_request))
}

/// Estimate simultaneous peak usage for each device. The reserve is computed as a
/// fraction of allocated bytes (weights, activations, and workspace), rounded up.
pub fn estimate(
    input: &InputConfig,
    concurrency: &BTreeMap<String, usize>,
) -> Result<EstimateReport, EstimateError> {
    let mut device_reports = Vec::with_capacity(input.devices.len());
    let mut total_peak_bytes = 0_u64;
    let mut total_capacity_bytes = 0_u64;
    let mut total_persistent_bytes = 0_u64;
    let mut total_request_scaled_bytes = 0_u64;
    let mut total_workspace_bytes = 0_u64;
    let mut total_allocator_reserve_bytes = 0_u64;

    for device in &input.devices {
        let mut persistent_bytes = 0_u64;
        let mut request_scaled_bytes = 0_u64;
        let mut workspace_bytes = 0_u64;
        for workload in &input.workloads {
            let count = concurrency
                .get(&workload.id)
                .copied()
                .unwrap_or(workload.concurrency as usize);
            if count == 0 {
                continue;
            }
            let copies = count as u64;
            for tensor in &workload.model_tensors {
                if tensor.device_id == device.id {
                    let bytes =
                        tensor
                            .precision
                            .storage_bytes(tensor.elements)
                            .ok_or_else(|| {
                                EstimateError(
                                    "byte count overflow while computing model tensor".to_string(),
                                )
                            })?;
                    persistent_bytes = checked_add(persistent_bytes, bytes, "persistent weights")?;
                }
            }
            let (activation, workspace) = workload_request_bytes(workload)?;
            request_scaled_bytes = checked_add(
                request_scaled_bytes,
                checked_mul(activation, copies, "concurrent activations")?,
                "request-scaled activations",
            )?;
            workspace_bytes = checked_add(
                workspace_bytes,
                checked_mul(workspace, copies, "concurrent workspace")?,
                "workspace total",
            )?;
        }
        let allocated = checked_add(
            checked_add(persistent_bytes, request_scaled_bytes, "allocated memory")?,
            workspace_bytes,
            "allocated memory",
        )?;
        let allocator_reserve_bytes =
            ((device.capacity_bytes as f64) * device.allocator_reserve_fraction).ceil() as u64;
        let peak_bytes = checked_add(allocated, allocator_reserve_bytes, "peak memory")?;
        let safe = peak_bytes <= device.capacity_bytes;
        let headroom_bytes = i128::from(device.capacity_bytes) - i128::from(peak_bytes);
        let components = [
            ("persistent", persistent_bytes),
            ("request_scaled", request_scaled_bytes),
            ("workspace", workspace_bytes),
            ("allocator_reserve", allocator_reserve_bytes),
        ];
        let limiting_component = components
            .into_iter()
            .max_by_key(|(_, bytes)| *bytes)
            .map(|(name, _)| name.to_string())
            .unwrap_or_else(|| "none".to_string());
        total_peak_bytes = checked_add(total_peak_bytes, peak_bytes, "aggregate peak")?;
        total_capacity_bytes = checked_add(
            total_capacity_bytes,
            device.capacity_bytes,
            "aggregate capacity",
        )?;
        total_persistent_bytes = checked_add(
            total_persistent_bytes,
            persistent_bytes,
            "aggregate persistent memory",
        )?;
        total_request_scaled_bytes = checked_add(
            total_request_scaled_bytes,
            request_scaled_bytes,
            "aggregate request-scaled activations",
        )?;
        total_workspace_bytes = checked_add(
            total_workspace_bytes,
            workspace_bytes,
            "aggregate workspace",
        )?;
        total_allocator_reserve_bytes = checked_add(
            total_allocator_reserve_bytes,
            allocator_reserve_bytes,
            "aggregate allocator reserve",
        )?;
        device_reports.push(DeviceEstimate {
            device_id: device.id.clone(),
            capacity_bytes: device.capacity_bytes,
            persistent_bytes,
            request_scaled_bytes,
            workspace_bytes,
            allocator_reserve_bytes,
            peak_bytes,
            headroom_bytes,
            safe,
            limiting_component,
        });
    }

    let limiting_device_id = device_reports
        .iter()
        .min_by_key(|device| device.headroom_bytes)
        .map(|device| device.device_id.clone());
    Ok(EstimateReport {
        safe: device_reports.iter().all(|device| device.safe),
        devices: device_reports,
        persistent_bytes: total_persistent_bytes,
        request_scaled_bytes: total_request_scaled_bytes,
        workspace_bytes: total_workspace_bytes,
        allocator_reserve_bytes: total_allocator_reserve_bytes,
        total_peak_bytes,
        total_capacity_bytes,
        total_headroom_bytes: i128::from(total_capacity_bytes) - i128::from(total_peak_bytes),
        limiting_device_id,
    })
}
