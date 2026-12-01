use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DType {
    F16,
    Bf16,
    F32,
    F64,
    I8,
    I32,
}
impl DType {
    pub fn bytes(self) -> u64 {
        match self {
            Self::F16 | Self::Bf16 => 2,
            Self::F32 | Self::I32 => 4,
            Self::F64 => 8,
            Self::I8 => 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tensor {
    pub name: String,
    pub shape: Vec<u64>,
    pub dtype: DType,
    #[serde(default)]
    pub external: bool,
}
impl Tensor {
    pub fn bytes(&self) -> Result<u64, String> {
        self.shape.iter().try_fold(self.dtype.bytes(), |n, d| {
            n.checked_mul(*d)
                .ok_or_else(|| format!("tensor {} size overflow", self.name))
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Operation {
    pub name: String,
    pub flops: u64,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    #[serde(default)]
    pub intermediate: Option<String>,
    #[serde(default)]
    pub fusion_group: Option<String>,
    #[serde(default)]
    pub resources: Resources,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resources {
    #[serde(default)]
    pub shared_memory_bytes: u64,
    #[serde(default)]
    pub registers_per_thread: u32,
    #[serde(default = "default_threads")]
    pub threads: u32,
}
fn default_threads() -> u32 {
    256
}
impl Default for Resources {
    fn default() -> Self {
        Self {
            shared_memory_bytes: 0,
            registers_per_thread: 0,
            threads: default_threads(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub name: String,
    pub tensors: Vec<Tensor>,
    pub operations: Vec<Operation>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineProfile {
    pub name: String,
    pub peak_flops_per_second: f64,
    pub memory_bytes_per_second: f64,
    pub launch_overhead_seconds: f64,
    #[serde(default)]
    pub max_shared_memory_bytes: u64,
    #[serde(default)]
    pub max_registers_per_thread: u32,
    #[serde(default = "default_max_threads")]
    pub max_threads: u32,
}
fn default_max_threads() -> u32 {
    1024
}

impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || self.operations.is_empty() {
            return Err("workload name and at least one operation are required".into());
        }
        let mut tensors = BTreeMap::new();
        for t in &self.tensors {
            if t.name.is_empty() || t.shape.is_empty() || t.shape.contains(&0) {
                return Err(format!(
                    "tensor {} needs a name and positive dimensions",
                    t.name
                ));
            }
            t.bytes()?;
            if tensors.insert(t.name.as_str(), t).is_some() {
                return Err(format!("duplicate tensor {}", t.name));
            }
        }
        let mut ops = BTreeMap::new();
        for op in &self.operations {
            if op.name.is_empty() || op.resources.threads == 0 {
                return Err(format!(
                    "operation {} needs a name, positive FLOPs, and positive threads",
                    op.name
                ));
            }
            if ops.insert(op.name.as_str(), op).is_some() {
                return Err(format!("duplicate operation {}", op.name));
            }
            for key in op.reads.iter().chain(op.writes.iter()) {
                if !tensors.contains_key(key.as_str()) {
                    return Err(format!(
                        "operation {} references missing tensor {key}",
                        op.name
                    ));
                }
            }
            if op.reads.is_empty() || op.writes.is_empty() {
                return Err(format!(
                    "operation {} must declare reads and writes",
                    op.name
                ));
            }
            if let Some(intermediate) = &op.intermediate {
                if !op.writes.contains(intermediate) {
                    return Err(format!(
                        "operation {} intermediate must be one of its writes",
                        op.name
                    ));
                }
            }
        }
        Ok(())
    }
}
impl MachineProfile {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty()
            || !self.peak_flops_per_second.is_finite()
            || self.peak_flops_per_second <= 0.0
            || !self.memory_bytes_per_second.is_finite()
            || self.memory_bytes_per_second <= 0.0
            || !self.launch_overhead_seconds.is_finite()
            || self.launch_overhead_seconds < 0.0
            || self.max_threads == 0
        {
            return Err(
                "machine profile rates must be positive and launch overhead nonnegative".into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Estimate {
    pub workload: String,
    pub profile: String,
    pub operations: usize,
    pub flops: u64,
    pub bytes_transferred: u64,
    pub arithmetic_intensity_flops_per_byte: f64,
    pub compute_bound_seconds: f64,
    pub bandwidth_bound_seconds: f64,
    pub launch_bound_seconds: f64,
    pub predicted_seconds: f64,
    pub bottleneck: Bottleneck,
    pub assumptions: Vec<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Bottleneck {
    Compute,
    Bandwidth,
    Launch,
}
pub fn estimate(w: &Workload, m: &MachineProfile) -> Result<Estimate, String> {
    w.validate()?;
    m.validate()?;
    let tensors: BTreeMap<_, _> = w.tensors.iter().map(|t| (t.name.as_str(), t)).collect();
    let flops = w.operations.iter().try_fold(0u64, |a, o| {
        a.checked_add(o.flops)
            .ok_or_else(|| "FLOP total overflow".to_string())
    })?;
    let mut bytes = 0u64;
    for op in &w.operations {
        for name in op.reads.iter().chain(op.writes.iter()) {
            bytes = bytes
                .checked_add(tensors[name.as_str()].bytes()?)
                .ok_or_else(|| "traffic total overflow".to_string())?;
        }
    }
    let compute = flops as f64 / m.peak_flops_per_second;
    let bandwidth = bytes as f64 / m.memory_bytes_per_second;
    let launch = m.launch_overhead_seconds * w.operations.len() as f64;
    let (bottleneck, predicted_seconds) = if launch >= compute.max(bandwidth) {
        (Bottleneck::Launch, launch)
    } else if compute >= bandwidth {
        (Bottleneck::Compute, compute)
    } else {
        (Bottleneck::Bandwidth, bandwidth)
    };
    Ok(Estimate { workload:w.name.clone(), profile:m.name.clone(), operations:w.operations.len(), flops, bytes_transferred:bytes, arithmetic_intensity_flops_per_byte:flops as f64 / bytes as f64, compute_bound_seconds:compute, bandwidth_bound_seconds:bandwidth, launch_bound_seconds:launch, predicted_seconds, bottleneck, assumptions:vec!["Declared FLOPs are exact and tensor reads/writes transfer each full tensor once per operation.".into(), "Peak throughput and bandwidth are sustained ceilings with no cache reuse, occupancy loss, overlap, or synchronization cost.".into(), "Every operation incurs the profile launch overhead unless fused.".into()] })
}

#[derive(Debug, Clone, Serialize)]
pub struct FusionCandidate {
    pub operations: Vec<String>,
    pub bytes_materialized_avoided: u64,
    pub launches_saved: usize,
    pub estimated_seconds_saved: f64,
    pub eligible: bool,
    pub reason: String,
}
#[derive(Debug, Clone, Copy)]
pub struct FusionLimits {
    pub max_operations: usize,
    pub max_shared_memory_bytes: u64,
    pub max_registers_per_thread: u32,
    pub max_threads: u32,
}
impl Default for FusionLimits {
    fn default() -> Self {
        Self {
            max_operations: 4,
            max_shared_memory_bytes: 48 * 1024,
            max_registers_per_thread: 128,
            max_threads: 1024,
        }
    }
}
pub fn fusion_candidates(
    w: &Workload,
    m: &MachineProfile,
    limits: FusionLimits,
) -> Result<Vec<FusionCandidate>, String> {
    w.validate()?;
    m.validate()?;
    let tensors: BTreeMap<_, _> = w.tensors.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut groups: BTreeMap<String, Vec<&Operation>> = BTreeMap::new();
    for op in &w.operations {
        if let Some(group) = &op.fusion_group {
            groups.entry(group.clone()).or_default().push(op);
        }
    }
    let mut result = Vec::new();
    for (_, ops) in groups {
        if ops.len() < 2 {
            continue;
        }
        let names: Vec<_> = ops.iter().map(|o| o.name.clone()).collect();
        let mut avoided = 0u64;
        let mut safe = true;
        for (i, op) in ops.iter().enumerate() {
            if let Some(mid) = &op.intermediate {
                let consumed = ops.iter().skip(i + 1).any(|next| next.reads.contains(mid));
                let externally_used = tensors[mid.as_str()].external
                    || w.operations.iter().any(|other| {
                        !ops.iter().any(|member| std::ptr::eq(*member, other))
                            && other.reads.contains(mid)
                    });
                if consumed && !externally_used {
                    avoided = avoided
                        .checked_add(
                            tensors[mid.as_str()]
                                .bytes()?
                                .checked_mul(2)
                                .ok_or_else(|| "materialized bytes overflow".to_string())?,
                        )
                        .ok_or_else(|| "materialized bytes overflow".to_string())?;
                } else {
                    safe = false;
                }
            }
        }
        let max_shared = ops
            .iter()
            .map(|o| o.resources.shared_memory_bytes)
            .max()
            .unwrap_or(0);
        let max_regs = ops
            .iter()
            .map(|o| o.resources.registers_per_thread)
            .max()
            .unwrap_or(0);
        let max_threads = ops.iter().map(|o| o.resources.threads).max().unwrap_or(0);
        let eligible = safe
            && ops.len() <= limits.max_operations
            && ops.len() <= m.max_threads as usize
            && max_shared <= limits.max_shared_memory_bytes
            && (m.max_shared_memory_bytes == 0 || max_shared <= m.max_shared_memory_bytes)
            && max_regs <= limits.max_registers_per_thread
            && (m.max_registers_per_thread == 0 || max_regs <= m.max_registers_per_thread)
            && max_threads <= limits.max_threads.min(m.max_threads);
        let saved = ops.len() - 1;
        let time =
            avoided as f64 / m.memory_bytes_per_second + saved as f64 * m.launch_overhead_seconds;
        let reason = if !safe {
            "intermediate is externally observable or has no declared fused consumer"
        } else if ops.len() > limits.max_operations {
            "operation-count limit exceeded"
        } else if max_shared > limits.max_shared_memory_bytes
            || (m.max_shared_memory_bytes != 0 && max_shared > m.max_shared_memory_bytes)
            || max_regs > limits.max_registers_per_thread
            || (m.max_registers_per_thread != 0 && max_regs > m.max_registers_per_thread)
            || max_threads > limits.max_threads.min(m.max_threads)
        {
            "resource limit exceeded"
        } else {
            "safe under declared fusion group and resource limits"
        };
        result.push(FusionCandidate {
            operations: names,
            bytes_materialized_avoided: avoided,
            launches_saved: saved,
            estimated_seconds_saved: if eligible { time } else { 0.0 },
            eligible,
            reason: reason.into(),
        });
    }
    result.sort_by(|a, b| {
        b.estimated_seconds_saved
            .total_cmp(&a.estimated_seconds_saved)
            .then_with(|| a.operations.cmp(&b.operations))
    });
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workload(flops: u64) -> Workload {
        Workload {
            name: "synthetic".into(),
            tensors: vec![
                Tensor {
                    name: "x".into(),
                    shape: vec![1024],
                    dtype: DType::F32,
                    external: true,
                },
                Tensor {
                    name: "y".into(),
                    shape: vec![1024],
                    dtype: DType::F32,
                    external: false,
                },
            ],
            operations: vec![Operation {
                name: "op".into(),
                flops,
                reads: vec!["x".into()],
                writes: vec!["y".into()],
                intermediate: None,
                fusion_group: None,
                resources: Resources::default(),
            }],
        }
    }
    fn machine() -> MachineProfile {
        MachineProfile {
            name: "test".into(),
            peak_flops_per_second: 1e6,
            memory_bytes_per_second: 1e6,
            launch_overhead_seconds: 1e-6,
            max_shared_memory_bytes: 49152,
            max_registers_per_thread: 255,
            max_threads: 1024,
        }
    }
    #[test]
    fn hand_computable_roofline_classes() {
        let m = machine();
        assert_eq!(
            estimate(&workload(1_000_000), &m).unwrap().bottleneck,
            Bottleneck::Compute
        );
        assert_eq!(
            estimate(&workload(1), &m).unwrap().bottleneck,
            Bottleneck::Bandwidth
        );
        let mut launch = m.clone();
        launch.launch_overhead_seconds = 0.01;
        assert_eq!(
            estimate(&workload(1), &launch).unwrap().bottleneck,
            Bottleneck::Launch
        );
    }
    #[test]
    fn rejects_bad_shape_and_plans_only_safe_materialization() {
        let mut w = workload(100);
        w.tensors[0].shape[0] = 0;
        assert!(w.validate().is_err());
        let mut w = workload(100);
        w.tensors.push(Tensor {
            name: "z".into(),
            shape: vec![1024],
            dtype: DType::F32,
            external: false,
        });
        w.operations = vec![
            Operation {
                name: "a".into(),
                flops: 10,
                reads: vec!["x".into()],
                writes: vec!["y".into()],
                intermediate: Some("y".into()),
                fusion_group: Some("g".into()),
                resources: Resources::default(),
            },
            Operation {
                name: "b".into(),
                flops: 10,
                reads: vec!["y".into()],
                writes: vec!["z".into()],
                intermediate: None,
                fusion_group: Some("g".into()),
                resources: Resources::default(),
            },
        ];
        let p = fusion_candidates(&w, &machine(), FusionLimits::default()).unwrap();
        assert!(p[0].eligible);
        assert_eq!(p[0].bytes_materialized_avoided, 8192);
    }
}
