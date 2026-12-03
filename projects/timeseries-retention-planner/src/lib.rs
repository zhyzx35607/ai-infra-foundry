use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MAX_TIERS: usize = 32;
const MAX_SCENARIOS: usize = 64;
const MAX_SERIES: u64 = 1_000_000_000;
const MAX_HORIZON: u64 = 100 * 365 * 86_400;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    pub series: u64,
    pub horizon_seconds: u64,
    #[serde(default)]
    pub as_of_unix_seconds: u64,
    #[serde(default)]
    pub late_data_seconds: u64,
    pub tiers: Vec<Tier>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tier {
    pub name: String,
    pub resolution_seconds: u64,
    pub retention_seconds: u64,
    pub aggregation: Aggregation,
    pub bytes_per_sample: u64,
    #[serde(default)]
    pub fixed_bytes_per_series: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Aggregation {
    Raw,
    Mean,
    Sum,
    Min,
    Max,
    Last,
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub name: String,
    pub as_of_unix_seconds: u64,
    pub tiers: Vec<TierEstimate>,
    /// Stored records across tiers, including late-data grace rows.
    pub total_samples: u64,
    pub nominal_samples: u64,
    pub late_grace_samples: u64,
    pub total_bytes: u64,
    /// Raw-resolution observations possible over the configured horizon.
    pub raw_samples: u64,
    /// Raw-resolution observations that fall within retained age bands.
    pub retained_raw_observations: u64,
    pub estimated_lost_raw_observations: f64,
    /// Cadence-reduction proxy weighted over retained raw observations.
    pub estimated_resolution_loss_fraction: f64,
    /// Kept for consumers of the initial schema. This is the same cadence proxy.
    pub discarded_sample_fraction: f64,
    pub transitions: Vec<Transition>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TierEstimate {
    pub name: String,
    pub aggregation: Aggregation,
    pub resolution_seconds: u64,
    pub retention_start_seconds: u64,
    pub projected_end_seconds: u64,
    pub storage_end_seconds: u64,
    pub bytes_per_sample: u64,
    pub fixed_bytes_per_series: u64,
    pub raw_observations_per_series: u64,
    pub estimated_lost_raw_observations_per_series: f64,
    pub estimated_resolution_loss_fraction: f64,
    pub nominal_samples_per_series: u64,
    pub late_grace_samples_per_series: u64,
    pub retained_samples_per_series: u64,
    pub nominal_samples: u64,
    pub late_grace_samples: u64,
    pub samples: u64,
    pub nominal_bytes: u64,
    pub late_grace_bytes: u64,
    pub fixed_bytes: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Transition {
    pub from: String,
    pub to: String,
    pub boundary_seconds: u64,
    pub active_in_horizon: bool,
    pub source_aligned: bool,
    pub aligned: bool,
    pub source_bucket_start_age_seconds: i64,
    pub source_bucket_end_age_seconds: u64,
    pub target_bucket_start_age_seconds: i64,
    pub target_bucket_end_age_seconds: u64,
    pub bucket_finalization_age_seconds: u64,
    pub late_data_seconds: u64,
    pub late_grace_samples_per_series: u64,
    pub late_grace_samples: u64,
}

/// Estimate retained rows and storage for a single policy.
///
/// Tier retention windows form contiguous age bands. A bucket is counted when
/// its epoch-aligned interval intersects the band's half-open interval. This
/// deliberately retains the boundary bucket on both sides when grids do not
/// align, making the overlap visible in `transitions` and diagnostics.
pub fn plan(scenario: &Scenario) -> Result<Plan, String> {
    validate(scenario)?;

    let raw_resolution = scenario.tiers[0].resolution_seconds;
    let raw_samples_per_series = grid_points_in_half_open(
        0,
        scenario.horizon_seconds,
        raw_resolution,
        scenario.as_of_unix_seconds % raw_resolution,
    )?;
    let raw_samples = raw_samples_per_series
        .checked_mul(scenario.series)
        .ok_or_else(|| "raw sample count overflow".to_owned())?;

    let mut estimates = Vec::with_capacity(scenario.tiers.len());
    let mut diagnostics = Vec::new();
    let mut total_samples = 0u64;
    let mut nominal_samples = 0u64;
    let mut late_grace_samples = 0u64;
    let mut total_bytes = 0u64;
    let mut retained_raw_observations = 0u64;
    let mut estimated_lost_raw_observations = 0.0;

    for (index, tier) in scenario.tiers.iter().enumerate() {
        let start = if index == 0 {
            0
        } else {
            scenario.tiers[index - 1].retention_seconds
        };
        let projected_end = tier.retention_seconds.min(scenario.horizon_seconds);
        let nominal_per_series = bucket_intersections(
            start,
            projected_end,
            tier.resolution_seconds,
            scenario.as_of_unix_seconds % tier.resolution_seconds,
        )?;
        let has_transition = index + 1 < scenario.tiers.len();
        let transition_is_active =
            has_transition && tier.retention_seconds < scenario.horizon_seconds;
        let storage_end = if transition_is_active {
            tier.retention_seconds
                .checked_add(scenario.late_data_seconds)
                .ok_or_else(|| "late-data storage window overflow".to_owned())?
        } else {
            projected_end
        };
        let grace_per_series = if transition_is_active {
            grid_points_in_half_open(
                tier.retention_seconds,
                storage_end,
                tier.resolution_seconds,
                scenario.as_of_unix_seconds % tier.resolution_seconds,
            )?
        } else {
            0
        };
        let retained_per_series = nominal_per_series
            .checked_add(grace_per_series)
            .ok_or_else(|| "per-series sample count overflow".to_owned())?;
        let tier_nominal_samples = nominal_per_series
            .checked_mul(scenario.series)
            .ok_or_else(|| "sample count overflow".to_owned())?;
        let tier_grace_samples = grace_per_series
            .checked_mul(scenario.series)
            .ok_or_else(|| "late-grace sample count overflow".to_owned())?;
        let tier_samples = tier_nominal_samples
            .checked_add(tier_grace_samples)
            .ok_or_else(|| "tier sample count overflow".to_owned())?;

        let nominal_bytes = tier_nominal_samples
            .checked_mul(tier.bytes_per_sample)
            .ok_or_else(|| "nominal storage estimate overflow".to_owned())?;
        let grace_bytes = tier_grace_samples
            .checked_mul(tier.bytes_per_sample)
            .ok_or_else(|| "late-grace storage estimate overflow".to_owned())?;
        let fixed_bytes = if retained_per_series == 0 {
            0
        } else {
            scenario
                .series
                .checked_mul(tier.fixed_bytes_per_series)
                .ok_or_else(|| "fixed storage estimate overflow".to_owned())?
        };
        let tier_bytes = nominal_bytes
            .checked_add(grace_bytes)
            .and_then(|bytes| bytes.checked_add(fixed_bytes))
            .ok_or_else(|| "tier storage estimate overflow".to_owned())?;

        let raw_observations_per_series = grid_points_in_half_open(
            start,
            projected_end,
            raw_resolution,
            scenario.as_of_unix_seconds % raw_resolution,
        )?;
        let tier_loss_fraction = 1.0 - (raw_resolution as f64 / tier.resolution_seconds as f64);
        let tier_lost_per_series = raw_observations_per_series as f64 * tier_loss_fraction.max(0.0);
        let tier_lost_total = tier_lost_per_series * scenario.series as f64;

        total_samples = total_samples
            .checked_add(tier_samples)
            .ok_or_else(|| "total sample count overflow".to_owned())?;
        nominal_samples = nominal_samples
            .checked_add(tier_nominal_samples)
            .ok_or_else(|| "nominal sample count overflow".to_owned())?;
        late_grace_samples = late_grace_samples
            .checked_add(tier_grace_samples)
            .ok_or_else(|| "late-grace sample count overflow".to_owned())?;
        total_bytes = total_bytes
            .checked_add(tier_bytes)
            .ok_or_else(|| "total storage estimate overflow".to_owned())?;
        retained_raw_observations = retained_raw_observations
            .checked_add(
                raw_observations_per_series
                    .checked_mul(scenario.series)
                    .ok_or_else(|| "retained raw observation count overflow".to_owned())?,
            )
            .ok_or_else(|| "retained raw observation count overflow".to_owned())?;
        estimated_lost_raw_observations += tier_lost_total;

        estimates.push(TierEstimate {
            name: tier.name.clone(),
            aggregation: tier.aggregation,
            resolution_seconds: tier.resolution_seconds,
            retention_start_seconds: start,
            projected_end_seconds: projected_end,
            storage_end_seconds: storage_end,
            bytes_per_sample: tier.bytes_per_sample,
            fixed_bytes_per_series: tier.fixed_bytes_per_series,
            raw_observations_per_series,
            estimated_lost_raw_observations_per_series: tier_lost_per_series,
            estimated_resolution_loss_fraction: if raw_observations_per_series == 0 {
                0.0
            } else {
                tier_lost_per_series / raw_observations_per_series as f64
            },
            nominal_samples_per_series: nominal_per_series,
            late_grace_samples_per_series: grace_per_series,
            retained_samples_per_series: retained_per_series,
            nominal_samples: tier_nominal_samples,
            late_grace_samples: tier_grace_samples,
            samples: tier_samples,
            nominal_bytes,
            late_grace_bytes: grace_bytes,
            fixed_bytes,
            bytes: tier_bytes,
        });
    }

    let transitions = build_transitions(scenario, &estimates, &mut diagnostics)?;
    let resolution_loss_fraction = if retained_raw_observations == 0 {
        0.0
    } else {
        (estimated_lost_raw_observations / retained_raw_observations as f64).clamp(0.0, 1.0)
    };

    if let Some(last_tier) = scenario
        .tiers
        .last()
        .filter(|tier| tier.retention_seconds < scenario.horizon_seconds)
    {
        let retained_end = last_tier.retention_seconds;
        diagnostics.push(format!(
            "retention ends at {retained_end}s before the {horizon}s horizon; older ages expire without a retained tier",
            horizon = scenario.horizon_seconds
        ));
    }
    if scenario.tiers.len() > 1 {
        diagnostics.push(
            "resolution loss is a cadence-based proxy and does not model signal-specific aggregation error"
                .to_owned(),
        );
    }

    Ok(Plan {
        name: scenario.name.clone(),
        as_of_unix_seconds: scenario.as_of_unix_seconds,
        tiers: estimates,
        total_samples,
        nominal_samples,
        late_grace_samples,
        total_bytes,
        raw_samples,
        retained_raw_observations,
        estimated_lost_raw_observations,
        estimated_resolution_loss_fraction: resolution_loss_fraction,
        discarded_sample_fraction: resolution_loss_fraction,
        transitions,
        diagnostics,
    })
}

/// Plan several named policies in caller order for stable comparison output.
pub fn compare(scenarios: &[Scenario]) -> Result<Vec<Plan>, String> {
    if scenarios.is_empty() || scenarios.len() > MAX_SCENARIOS {
        return Err(format!(
            "comparison must contain 1..={MAX_SCENARIOS} scenarios"
        ));
    }
    let mut names = HashSet::with_capacity(scenarios.len());
    for scenario in scenarios {
        if !names.insert(scenario.name.as_str()) {
            return Err(format!("duplicate scenario name {:?}", scenario.name));
        }
    }
    scenarios.iter().map(plan).collect()
}

fn build_transitions(
    scenario: &Scenario,
    estimates: &[TierEstimate],
    diagnostics: &mut Vec<String>,
) -> Result<Vec<Transition>, String> {
    let mut transitions = Vec::with_capacity(scenario.tiers.len().saturating_sub(1));
    for index in 0..scenario.tiers.len().saturating_sub(1) {
        let from = &scenario.tiers[index];
        let to = &scenario.tiers[index + 1];
        let boundary = from.retention_seconds;
        let active = boundary < scenario.horizon_seconds;
        let source_phase = scenario.as_of_unix_seconds % from.resolution_seconds;
        let target_phase = scenario.as_of_unix_seconds % to.resolution_seconds;
        let (source_bucket_start, source_bucket_end) =
            bucket_age_interval(boundary, from.resolution_seconds, source_phase)?;
        let (target_bucket_start, target_bucket_end) =
            bucket_age_interval(boundary, to.resolution_seconds, target_phase)?;
        let finalization_age = target_bucket_end
            .checked_add(scenario.late_data_seconds)
            .ok_or_else(|| "transition finalization age overflow".to_owned())?;
        let source_aligned = boundary % from.resolution_seconds == source_phase;
        let aligned = boundary % to.resolution_seconds == target_phase;
        let grace_per_series = estimates[index].late_grace_samples_per_series;
        let grace_samples = grace_per_series
            .checked_mul(scenario.series)
            .ok_or_else(|| "transition late-grace count overflow".to_owned())?;

        if active && !source_aligned {
            diagnostics.push(format!(
                "transition {} -> {} at age {boundary}s is unaligned on the source grid: age bucket [{source_bucket_start}, {source_bucket_end})s crosses the tier boundary",
                from.name, to.name
            ));
        }
        if active && !aligned {
            diagnostics.push(format!(
                "transition {} -> {} at age {boundary}s is unaligned on the target grid: age bucket [{target_bucket_start}, {target_bucket_end})s crosses the tier boundary",
                from.name, to.name
            ));
        }
        if active && scenario.late_data_seconds > 0 {
            diagnostics.push(format!(
                "late data allowance of {}s adds {grace_per_series} source-tier grace samples per series at {} -> {}; the target bucket finalizes at age {finalization_age}s",
                scenario.late_data_seconds, from.name, to.name
            ));
        }

        transitions.push(Transition {
            from: from.name.clone(),
            to: to.name.clone(),
            boundary_seconds: boundary,
            active_in_horizon: active,
            source_aligned,
            aligned,
            source_bucket_start_age_seconds: source_bucket_start,
            source_bucket_end_age_seconds: source_bucket_end,
            target_bucket_start_age_seconds: target_bucket_start,
            target_bucket_end_age_seconds: target_bucket_end,
            bucket_finalization_age_seconds: finalization_age,
            late_data_seconds: scenario.late_data_seconds,
            late_grace_samples_per_series: grace_per_series,
            late_grace_samples: grace_samples,
        });
    }
    Ok(transitions)
}

fn validate(scenario: &Scenario) -> Result<(), String> {
    if scenario.name.trim().is_empty() || scenario.name.len() > 128 {
        return Err("scenario name must contain 1..=128 non-whitespace bytes".to_owned());
    }
    if scenario.series == 0 || scenario.series > MAX_SERIES {
        return Err(format!("series count must be between 1 and {MAX_SERIES}"));
    }
    if scenario.horizon_seconds == 0 || scenario.horizon_seconds > MAX_HORIZON {
        return Err(format!(
            "horizon must be between 1 and {MAX_HORIZON} seconds"
        ));
    }
    if scenario.late_data_seconds > scenario.horizon_seconds {
        return Err("late-data allowance cannot exceed the configured horizon".to_owned());
    }
    if scenario.tiers.is_empty() || scenario.tiers.len() > MAX_TIERS {
        return Err(format!("tier count must be between 1 and {MAX_TIERS}"));
    }

    let mut tier_names = HashSet::with_capacity(scenario.tiers.len());
    let mut previous: Option<&Tier> = None;
    for tier in &scenario.tiers {
        if tier.name.trim().is_empty() || tier.name.len() > 64 {
            return Err(format!(
                "tier name must contain 1..=64 non-whitespace bytes: {:?}",
                tier.name
            ));
        }
        if !tier_names.insert(tier.name.as_str()) {
            return Err(format!("duplicate tier name {:?}", tier.name));
        }
        if tier.resolution_seconds == 0
            || tier.resolution_seconds > MAX_HORIZON
            || tier.retention_seconds == 0
            || tier.retention_seconds > MAX_HORIZON
            || tier.bytes_per_sample == 0
        {
            return Err(format!(
                "tier {} has invalid resolution, retention, or encoding size",
                tier.name
            ));
        }
        match previous {
            None => {}
            Some(previous_tier) => {
                if tier.resolution_seconds <= previous_tier.resolution_seconds {
                    return Err(
                        "tier resolutions must be strictly increasing from fine to coarse"
                            .to_owned(),
                    );
                }
                if tier.retention_seconds <= previous_tier.retention_seconds {
                    return Err("tier retention windows must be strictly increasing".to_owned());
                }
            }
        }
        previous = Some(tier);
    }
    if scenario.tiers[0].aggregation != Aggregation::Raw {
        return Err("the finest tier must use raw aggregation".to_owned());
    }
    if let Some(tier) = scenario
        .tiers
        .iter()
        .skip(1)
        .find(|tier| tier.aggregation == Aggregation::Raw)
    {
        return Err(format!(
            "coarser tier {} must declare a downsampling aggregation",
            tier.name
        ));
    }
    Ok(())
}

/// Count epoch-aligned bucket intervals that intersect `[start, end)` in age space.
fn bucket_intersections(start: u64, end: u64, resolution: u64, phase: u64) -> Result<u64, String> {
    if end <= start {
        return Ok(0);
    }
    let resolution = i128::from(resolution);
    let phase = i128::from(phase);
    let first_bucket = (i128::from(start) - phase).div_euclid(resolution);
    let one_past_last_bucket = ceil_div(i128::from(end) - phase, resolution);
    u64::try_from(one_past_last_bucket - first_bucket)
        .map_err(|_| "bucket count is out of range".to_owned())
}

/// Count epoch-aligned sample timestamps in `[start, end)` in age space.
fn grid_points_in_half_open(
    start: u64,
    end: u64,
    resolution: u64,
    phase: u64,
) -> Result<u64, String> {
    if end <= start {
        return Ok(0);
    }
    let resolution = i128::from(resolution);
    let phase = i128::from(phase);
    let first_point = ceil_div(i128::from(start) - phase, resolution);
    let one_past_last_point = ceil_div(i128::from(end) - phase, resolution);
    u64::try_from(one_past_last_point - first_point)
        .map_err(|_| "grid point count is out of range".to_owned())
}

/// Return the age interval of the bucket crossing `boundary`, with grids phased
/// by the Unix time corresponding to age zero.
fn bucket_age_interval(boundary: u64, resolution: u64, phase: u64) -> Result<(i64, u64), String> {
    let resolution_i128 = i128::from(resolution);
    let phase_i128 = i128::from(phase);
    let start = phase_i128
        + (i128::from(boundary) - phase_i128).div_euclid(resolution_i128) * resolution_i128;
    let end = start + resolution_i128;
    let start =
        i64::try_from(start).map_err(|_| "transition bucket age is out of range".to_owned())?;
    let end = u64::try_from(end).map_err(|_| "transition bucket age is out of range".to_owned())?;
    Ok((start, end))
}

fn ceil_div(value: i128, divisor: i128) -> i128 {
    -(-value).div_euclid(divisor)
}
