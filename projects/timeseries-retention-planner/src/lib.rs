use serde::{Deserialize, Serialize};

const MAX_TIERS: usize = 32;
const MAX_SERIES: u64 = 1_000_000_000;
const MAX_HORIZON: u64 = 100 * 365 * 86_400;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub name: String,
    pub series: u64,
    pub horizon_seconds: u64,
    #[serde(default)]
    pub late_data_seconds: u64,
    pub tiers: Vec<Tier>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tier {
    pub name: String,
    pub resolution_seconds: u64,
    pub retention_seconds: u64,
    pub aggregation: Aggregation,
    pub bytes_per_sample: u64,
    #[serde(default)]
    pub fixed_bytes_per_series: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aggregation { Raw, Mean, Sum, Min, Max, Last }

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub name: String,
    pub tiers: Vec<TierEstimate>,
    pub total_samples: u64,
    pub total_bytes: u64,
    pub raw_samples: u64,
    pub discarded_sample_fraction: f64,
    pub transitions: Vec<Transition>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TierEstimate {
    pub name: String,
    pub retained_samples_per_series: u64,
    pub samples: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Transition {
    pub from: String,
    pub to: String,
    pub boundary_seconds: u64,
    pub aligned: bool,
    pub late_data_seconds: u64,
}

pub fn plan(s: &Scenario) -> Result<Plan, String> {
    validate(s)?;
    let mut estimates = Vec::new();
    let mut transitions = Vec::new();
    let mut diagnostics = Vec::new();
    let mut total_samples = 0u64;
    let mut total_bytes = 0u64;
    for (idx, tier) in s.tiers.iter().enumerate() {
        let age_start = if idx == 0 { 0 } else { s.tiers[idx - 1].retention_seconds };
        let age_end = tier.retention_seconds.min(s.horizon_seconds);
        let count = if age_end <= age_start { 0 } else {
            let first = age_start / tier.resolution_seconds;
            let last = (age_end - 1) / tier.resolution_seconds;
            last - first + 1
        };
        let samples = count.checked_mul(s.series).ok_or("sample count overflow")?;
        let bytes = samples.checked_mul(tier.bytes_per_sample)
            .and_then(|n| n.checked_add(s.series.checked_mul(tier.fixed_bytes_per_series)?))
            .ok_or("storage estimate overflow")?;
        total_samples = total_samples.checked_add(samples).ok_or("total sample count overflow")?;
        total_bytes = total_bytes.checked_add(bytes).ok_or("total storage overflow")?;
        estimates.push(TierEstimate { name: tier.name.clone(), retained_samples_per_series: count, samples, bytes });
        if idx > 0 {
            let boundary = s.tiers[idx - 1].retention_seconds;
            let aligned = boundary.is_multiple_of(tier.resolution_seconds);
            if !aligned { diagnostics.push(format!("transition {} -> {} at {boundary}s is unaligned; boundary bucket may be partial", s.tiers[idx - 1].name, tier.name)); }
            transitions.push(Transition { from: s.tiers[idx - 1].name.clone(), to: tier.name.clone(), boundary_seconds: boundary, aligned, late_data_seconds: s.late_data_seconds });
        }
    }
    let raw_samples = s.horizon_seconds.div_ceil(s.tiers[0].resolution_seconds).checked_mul(s.series).ok_or("raw sample count overflow")?;
    let fraction = if raw_samples == 0 { 0.0 } else { 1.0 - (total_samples as f64 / raw_samples as f64).min(1.0) };
    if s.late_data_seconds > 0 { diagnostics.push(format!("late data is accepted for {}s and may revise downsampled buckets", s.late_data_seconds)); }
    Ok(Plan { name:s.name.clone(), tiers: estimates, total_samples,total_bytes,raw_samples,discarded_sample_fraction:fraction,transitions,diagnostics })
}

fn validate(s: &Scenario) -> Result<(), String> {
    if s.name.is_empty() || s.name.len() > 128 { return Err("scenario name must contain 1..=128 bytes".into()); }
    if s.series == 0 || s.series > MAX_SERIES || s.horizon_seconds == 0 || s.horizon_seconds > MAX_HORIZON { return Err("series and horizon must be positive and within bounds".into()); }
    if s.tiers.is_empty() || s.tiers.len() > MAX_TIERS { return Err("tier count must be between 1 and 32".into()); }
    let mut previous: Option<&Tier> = None;
    for t in &s.tiers {
        if t.name.is_empty() || t.name.len() > 64 || t.resolution_seconds == 0 || t.retention_seconds == 0 || t.bytes_per_sample == 0 { return Err(format!("tier {} has invalid name or nonpositive resolution, retention, or encoding size", t.name)); }
        if let Some(p) = previous {
            if t.resolution_seconds <= p.resolution_seconds { return Err("tier resolutions must be strictly increasing from fine to coarse".into()); }
            if t.retention_seconds <= p.retention_seconds { return Err("tier retention windows must be strictly increasing".into()); }
            if t.retention_seconds > s.horizon_seconds { return Err("retention windows cannot exceed the configured horizon".into()); }
        } else if t.retention_seconds > s.horizon_seconds { return Err("retention windows cannot exceed the configured horizon".into()); }
        previous = Some(t);
    }
    if s.late_data_seconds > s.horizon_seconds { return Err("late-data allowance cannot exceed horizon".into()); }
    Ok(())
}

pub fn compare(scenarios: &[Scenario]) -> Result<Vec<Plan>, String> {
    if scenarios.is_empty() || scenarios.len() > 64 { return Err("comparison must contain 1..=64 scenarios".into()); }
    scenarios.iter().map(plan).collect()
}
