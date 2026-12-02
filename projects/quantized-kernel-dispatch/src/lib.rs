use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuantFormat {
    Int4,
    Int8,
    #[serde(rename = "uint8")]
    UInt8,
}

impl QuantFormat {
    fn bits(&self) -> u64 {
        match self {
            Self::Int4 => 4,
            Self::Int8 | Self::UInt8 => 8,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workload {
    pub id: String,
    pub m: u64,
    pub n: u64,
    pub k: u64,
    pub lhs_format: QuantFormat,
    pub rhs_format: QuantFormat,
    pub accumulation: String,
    #[serde(default)]
    pub workspace_limit_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KernelCapability {
    pub name: String,
    pub lhs_formats: Vec<QuantFormat>,
    pub rhs_formats: Vec<QuantFormat>,
    pub m_multiple: u64,
    pub n_multiple: u64,
    pub k_multiple: u64,
    pub lhs_alignment_bytes: u64,
    pub rhs_alignment_bytes: u64,
    pub accumulation_types: Vec<String>,
    pub workspace_bytes: u64,
    pub max_workspace_bytes: u64,
    pub latency_factor: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    pub workspace_weight: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CandidateDecision {
    pub kernel: String,
    pub accepted: bool,
    pub rejection_reasons: Vec<String>,
    pub estimated_workspace_bytes: u64,
    pub estimated_cost: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Decision {
    pub schema_version: u32,
    pub workload_id: String,
    pub selected_kernel: Option<String>,
    pub estimated_workspace_bytes: Option<u64>,
    pub trace: Vec<CandidateDecision>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchmarkInput {
    pub schema_version: u32,
    pub buckets: Vec<ShapeBucket>,
    pub candidates: Vec<KernelCapability>,
    pub policies: Vec<Policy>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShapeBucket {
    pub name: String,
    pub min_m: u64,
    pub max_m: u64,
    pub min_n: u64,
    pub max_n: u64,
    pub min_k: u64,
    pub max_k: u64,
    pub frequency: f64,
    pub workload: Workload,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyResult {
    pub policy: String,
    pub weighted_cost: f64,
    pub decisions: Vec<Decision>,
    pub bucket_diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComparisonReport {
    pub schema_version: u32,
    pub results: Vec<PolicyResult>,
}

fn alignment_bytes(elements: u64, bits: u64, alignment: u64) -> Option<u64> {
    let bytes = elements.checked_mul(bits)?.checked_add(7)?.checked_div(8)?;
    bytes
        .checked_add(alignment - 1)?
        .checked_div(alignment)?
        .checked_mul(alignment)
}

fn assess(workload: &Workload, kernel: &KernelCapability, policy: &Policy) -> CandidateDecision {
    let mut rejection_reasons = Vec::new();
    if workload.m == 0 || workload.n == 0 || workload.k == 0 {
        rejection_reasons.push("workload dimensions must be positive".to_string());
    }
    for (label, value) in [
        ("m", kernel.m_multiple),
        ("n", kernel.n_multiple),
        ("k", kernel.k_multiple),
        ("lhs alignment", kernel.lhs_alignment_bytes),
        ("rhs alignment", kernel.rhs_alignment_bytes),
    ] {
        if value == 0 {
            rejection_reasons.push(format!("kernel {label} constraint must be positive"));
        }
    }
    if !kernel.lhs_formats.contains(&workload.lhs_format) {
        rejection_reasons.push(format!(
            "lhs format {:?} is unsupported",
            workload.lhs_format
        ));
    }
    if !kernel.rhs_formats.contains(&workload.rhs_format) {
        rejection_reasons.push(format!(
            "rhs format {:?} is unsupported",
            workload.rhs_format
        ));
    }
    if !kernel.accumulation_types.contains(&workload.accumulation) {
        rejection_reasons.push(format!(
            "accumulation type {} is unsupported",
            workload.accumulation
        ));
    }
    for (label, dim, multiple) in [
        ("m", workload.m, kernel.m_multiple),
        ("n", workload.n, kernel.n_multiple),
        ("k", workload.k, kernel.k_multiple),
    ] {
        if multiple > 0 && dim % multiple != 0 {
            rejection_reasons.push(format!(
                "{label}={dim} is not divisible by required multiple {multiple}"
            ));
        }
    }
    let lhs = alignment_bytes(
        workload.m.saturating_mul(workload.k),
        workload.lhs_format.bits(),
        kernel.lhs_alignment_bytes,
    );
    let rhs = alignment_bytes(
        workload.k.saturating_mul(workload.n),
        workload.rhs_format.bits(),
        kernel.rhs_alignment_bytes,
    );
    if lhs.is_none() {
        rejection_reasons.push("lhs storage size overflowed".to_string());
    }
    if rhs.is_none() {
        rejection_reasons.push("rhs storage size overflowed".to_string());
    }
    let workspace = kernel.workspace_bytes;
    if workspace > kernel.max_workspace_bytes {
        rejection_reasons.push(format!(
            "workspace requirement {workspace} exceeds kernel limit {}",
            kernel.max_workspace_bytes
        ));
    }
    if workload
        .workspace_limit_bytes
        .is_some_and(|limit| workspace > limit)
    {
        rejection_reasons.push(format!(
            "workspace requirement {workspace} exceeds workload limit {}",
            workload.workspace_limit_bytes.unwrap_or(0)
        ));
    }
    let accepted = rejection_reasons.is_empty();
    let estimated_cost = if accepted {
        let ops = workload.m as f64 * workload.n as f64 * workload.k as f64;
        Some(ops * kernel.latency_factor + workspace as f64 * policy.workspace_weight)
    } else {
        None
    };
    CandidateDecision {
        kernel: kernel.name.clone(),
        accepted,
        rejection_reasons,
        estimated_workspace_bytes: workspace,
        estimated_cost,
    }
}

pub fn plan(workload: &Workload, candidates: &[KernelCapability], policy: &Policy) -> Decision {
    let mut trace: Vec<_> = candidates
        .iter()
        .map(|kernel| assess(workload, kernel, policy))
        .collect();
    trace.sort_by(|a, b| a.kernel.cmp(&b.kernel));
    let selected = trace.iter().filter(|item| item.accepted).min_by(|a, b| {
        a.estimated_cost
            .unwrap_or(f64::INFINITY)
            .total_cmp(&b.estimated_cost.unwrap_or(f64::INFINITY))
            .then_with(|| a.kernel.cmp(&b.kernel))
    });
    Decision {
        schema_version: 1,
        workload_id: workload.id.clone(),
        selected_kernel: selected.map(|item| item.kernel.clone()),
        estimated_workspace_bytes: selected.map(|item| item.estimated_workspace_bytes),
        trace,
    }
}

pub fn compare(input: &BenchmarkInput) -> ComparisonReport {
    let results = input
        .policies
        .iter()
        .map(|policy| {
            let decisions: Vec<_> = input
                .buckets
                .iter()
                .map(|bucket| plan(&bucket.workload, &input.candidates, policy))
                .collect();
        let bucket_diagnostics: Vec<_> = input.buckets.iter().filter_map(|bucket| {
            let workload = &bucket.workload;
            if workload.m < bucket.min_m || workload.m > bucket.max_m
                || workload.n < bucket.min_n || workload.n > bucket.max_n
                || workload.k < bucket.min_k || workload.k > bucket.max_k {
                Some(format!("bucket {} workload dimensions ({}, {}, {}) fall outside declared bounds", bucket.name, workload.m, workload.n, workload.k))
            } else { None }
        }).collect();
        let weighted_cost = input
                .buckets
                .iter()
                .zip(&decisions)
                .map(|(bucket, decision)| {
                    let cost = decision
                        .selected_kernel
                        .as_ref()
                        .and_then(|name| decision.trace.iter().find(|item| &item.kernel == name))
                        .and_then(|item| item.estimated_cost)
                        .unwrap_or(f64::INFINITY);
                    cost * bucket.frequency
                })
                .sum();
            PolicyResult {
                policy: policy.name.clone(),
                weighted_cost,
                decisions,
            bucket_diagnostics: bucket_diagnostics.clone(),
            }
        })
        .collect();
    ComparisonReport {
        schema_version: 1,
        results,
    }
}
