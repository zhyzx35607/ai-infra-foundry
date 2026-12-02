use serde::{Deserialize, Serialize};

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_KERNELS: usize = 100_000;

#[derive(Debug, Deserialize)]
pub struct Input {
    pub schema_version: u32,
    pub device: Device,
    pub trace: Trace,
}

#[derive(Debug, Deserialize)]
pub struct Device {
    pub name: String,
    pub peak_flops: f64,
    pub peak_bandwidth_bytes_per_s: f64,
    pub sm_count: u32,
    pub registers_per_sm: u32,
    pub shared_memory_bytes_per_sm: u64,
    pub max_threads_per_sm: u32,
    pub launch_overhead_us: f64,
    pub units: String,
}

#[derive(Debug, Deserialize)]
pub struct Trace {
    pub kernels: Vec<Kernel>,
}

#[derive(Debug, Deserialize)]
pub struct Kernel {
    pub name: String,
    pub duration_us: f64,
    pub flops: u64,
    pub dram_read_bytes: u64,
    pub dram_write_bytes: u64,
    pub registers_per_thread: u32,
    pub shared_memory_bytes_per_block: u64,
    pub threads_per_block: u32,
    #[serde(default)]
    pub unsupported_counters: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct KernelReport {
    pub name: String,
    pub duration_us: f64,
    pub arithmetic_intensity_flops_per_byte: f64,
    pub occupancy_bound: f64,
    pub bandwidth_bound_us: f64,
    pub compute_bound_us: f64,
    pub launch_overhead_us: f64,
    pub bottleneck: String,
    pub uncertainty_flags: Vec<String>,
    pub opportunity_score: f64,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub device: String,
    pub total_duration_us: f64,
    pub total_launch_overhead_us: f64,
    pub kernels: Vec<KernelReport>,
    pub opportunities: Vec<String>,
}

pub fn analyze(input: &Input) -> Result<Report, String> {
    let d = &input.device;
    if input.schema_version != 1 {
        return Err("schema_version must be 1".into());
    }
    if d.name.trim().is_empty() || d.units != "SI" {
        return Err(
            "device name is required and units must be SI (FLOP/s, byte/s, microseconds)".into(),
        );
    }
    if [
        d.peak_flops,
        d.peak_bandwidth_bytes_per_s,
        d.launch_overhead_us,
    ]
    .iter()
    .any(|x| !x.is_finite() || *x <= 0.0)
        || d.sm_count == 0
        || d.registers_per_sm == 0
        || d.shared_memory_bytes_per_sm == 0
        || d.max_threads_per_sm == 0
    {
        return Err("device capabilities must be finite and positive".into());
    }
    if input.trace.kernels.is_empty() || input.trace.kernels.len() > MAX_KERNELS {
        return Err("trace kernel count is empty or exceeds limit".into());
    }
    let mut reports = Vec::with_capacity(input.trace.kernels.len());
    for k in &input.trace.kernels {
        if k.name.trim().is_empty()
            || !k.duration_us.is_finite()
            || k.duration_us <= 0.0
            || k.threads_per_block == 0
        {
            return Err(format!("{}: required fields must be positive", k.name));
        }
        if !k.unsupported_counters.is_empty() {
            return Err(format!(
                "{}: unsupported counters: {}",
                k.name,
                k.unsupported_counters.join(", ")
            ));
        }
        let traffic = k.dram_read_bytes.saturating_add(k.dram_write_bytes);
        let intensity = if traffic == 0 {
            0.0
        } else {
            k.flops as f64 / traffic as f64
        };
        let by_registers = d
            .registers_per_sm
            .checked_div(k.registers_per_thread)
            .unwrap_or(d.max_threads_per_sm);
        let by_shared = d
            .shared_memory_bytes_per_sm
            .checked_div(k.shared_memory_bytes_per_block)
            .map(|blocks| blocks.min(u32::MAX as u64) as u32 * k.threads_per_block)
            .unwrap_or(u32::MAX);
        let resident = by_registers.min(by_shared).min(d.max_threads_per_sm);
        let occupancy = (resident as f64 / d.max_threads_per_sm as f64).clamp(0.0, 1.0);
        let bw = if traffic == 0 {
            0.0
        } else {
            traffic as f64 / d.peak_bandwidth_bytes_per_s * 1e6
        };
        let compute = k.flops as f64 / d.peak_flops * 1e6;
        let launch = d.launch_overhead_us.min(k.duration_us);
        let bottleneck = if launch >= bw.max(compute) {
            "launch"
        } else if bw >= compute {
            "bandwidth"
        } else {
            "compute"
        };
        let mut flags = Vec::new();
        if traffic == 0 {
            flags.push("no_memory_traffic_counter".into());
        }
        if k.registers_per_thread == 0 {
            flags.push("register_usage_missing".into());
        }
        if k.shared_memory_bytes_per_block == 0 {
            flags.push("shared_memory_usage_missing".into());
        }
        if occupancy < 0.5 {
            flags.push("low_occupancy_estimate".into());
        }
        reports.push(KernelReport {
            name: k.name.clone(),
            duration_us: k.duration_us,
            arithmetic_intensity_flops_per_byte: intensity,
            occupancy_bound: occupancy,
            bandwidth_bound_us: bw,
            compute_bound_us: compute,
            launch_overhead_us: launch,
            bottleneck: bottleneck.into(),
            uncertainty_flags: flags,
            opportunity_score: k.duration_us - launch,
        });
    }
    let total = reports.iter().map(|k| k.duration_us).sum();
    let launch = reports.iter().map(|k| k.launch_overhead_us).sum();
    reports.sort_by(|a, b| {
        b.opportunity_score
            .total_cmp(&a.opportunity_score)
            .then_with(|| a.name.cmp(&b.name))
    });
    let opportunities = reports
        .iter()
        .take(10)
        .map(|k| {
            format!(
                "{} ({}, {:.3} us attributable beyond launch)",
                k.name, k.bottleneck, k.opportunity_score
            )
        })
        .collect();
    Ok(Report {
        schema_version: 1,
        device: d.name.clone(),
        total_duration_us: total,
        total_launch_overhead_us: launch,
        kernels: reports,
        opportunities,
    })
}
