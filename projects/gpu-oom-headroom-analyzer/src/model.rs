use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Top-level workload description consumed by the planner.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputConfig {
    pub devices: Vec<Device>,
    pub workloads: Vec<Workload>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id: String,
    /// Usable physical memory in bytes before allocator reserve is applied.
    pub capacity_bytes: u64,
    /// Fraction of capacity held back for allocator fragmentation and runtime variance.
    pub allocator_reserve_fraction: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub id: String,
    pub model_tensors: Vec<ModelTensor>,
    pub request_shape: RequestShape,
    /// Maximum simultaneous requests represented by this workload.
    pub concurrency: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelTensor {
    pub id: String,
    /// Device that holds this tensor's persistent weights.
    pub device_id: String,
    pub elements: u64,
    pub precision: Precision,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    Fp32,
    Fp16,
    Bf16,
    Fp8,
    Int8,
    Int4,
}

impl Precision {
    pub const fn bits_per_element(&self) -> u64 {
        match self {
            Self::Fp32 => 32,
            Self::Fp16 | Self::Bf16 => 16,
            Self::Fp8 | Self::Int8 => 8,
            Self::Int4 => 4,
        }
    }

    /// Returns packed storage size, rounding a partial final byte upward.
    pub fn storage_bytes(&self, elements: u64) -> Option<u64> {
        elements
            .checked_mul(self.bits_per_element())?
            .checked_add(7)
            .map(|bits| bits / 8)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestShape {
    pub batch_size: u32,
    pub input_tokens: u32,
    pub output_tokens: u32,
    /// Peak live activation storage per token position, per request, in bytes.
    pub activation_bytes_per_token: u64,
    /// Peak temporary kernel/workspace storage per request, in bytes.
    pub workspace_bytes_per_request: u64,
}

impl RequestShape {
    pub fn token_positions(&self) -> Option<u64> {
        u64::from(self.input_tokens).checked_add(u64::from(self.output_tokens))
    }

    pub fn activation_bytes_per_request(&self) -> Option<u64> {
        self.token_positions()?
            .checked_mul(self.activation_bytes_per_token)
    }
}

impl InputConfig {
    /// Validate identifiers, references, dimensions, and arithmetic bounds.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if self.devices.is_empty() {
            errors.push("at least one device is required".to_owned());
        }
        if self.workloads.is_empty() {
            errors.push("at least one workload is required".to_owned());
        }

        let mut device_ids = HashSet::new();
        for device in &self.devices {
            if device.id.trim().is_empty() {
                errors.push("device id must not be empty".to_owned());
            }
            if !device_ids.insert(device.id.as_str()) {
                errors.push(format!("duplicate device id `{}`", device.id));
            }
            if device.capacity_bytes == 0 {
                errors.push(format!(
                    "device `{}` capacity_bytes must be positive",
                    device.id
                ));
            }
            if !device.allocator_reserve_fraction.is_finite()
                || !(0.0..1.0).contains(&device.allocator_reserve_fraction)
            {
                errors.push(format!(
                    "device `{}` allocator_reserve_fraction must be finite and in [0, 1)",
                    device.id
                ));
            }
        }

        let mut workload_ids = HashSet::new();
        for workload in &self.workloads {
            if workload.id.trim().is_empty() {
                errors.push("workload id must not be empty".to_owned());
            }
            if !workload_ids.insert(workload.id.as_str()) {
                errors.push(format!("duplicate workload id `{}`", workload.id));
            }
            if workload.concurrency == 0 {
                errors.push(format!(
                    "workload `{}` concurrency must be positive",
                    workload.id
                ));
            }
            if workload.request_shape.batch_size == 0 {
                errors.push(format!(
                    "workload `{}` batch_size must be positive",
                    workload.id
                ));
            }
            if workload.request_shape.input_tokens == 0 && workload.request_shape.output_tokens == 0
            {
                errors.push(format!(
                    "workload `{}` must have a positive input_tokens or output_tokens",
                    workload.id
                ));
            }
            if workload
                .request_shape
                .activation_bytes_per_request()
                .is_none()
            {
                errors.push(format!(
                    "workload `{}` activation memory calculation overflows u64",
                    workload.id
                ));
            }
            let mut tensor_ids = HashSet::new();
            for tensor in &workload.model_tensors {
                if tensor.id.trim().is_empty() {
                    errors.push(format!(
                        "workload `{}` has a tensor with an empty id",
                        workload.id
                    ));
                }
                if !tensor_ids.insert(tensor.id.as_str()) {
                    errors.push(format!(
                        "workload `{}` has duplicate tensor id `{}`",
                        workload.id, tensor.id
                    ));
                }
                if tensor.elements == 0 {
                    errors.push(format!(
                        "workload `{}` tensor `{}` elements must be positive",
                        workload.id, tensor.id
                    ));
                }
                if !device_ids.contains(tensor.device_id.as_str()) {
                    errors.push(format!(
                        "workload `{}` tensor `{}` references unknown device `{}`",
                        workload.id, tensor.id, tensor.device_id
                    ));
                }
                if tensor.precision.storage_bytes(tensor.elements).is_none() {
                    errors.push(format!(
                        "workload `{}` tensor `{}` storage size overflows u64",
                        workload.id, tensor.id
                    ));
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}
