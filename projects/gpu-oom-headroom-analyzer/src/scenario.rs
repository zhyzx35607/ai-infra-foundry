use crate::estimator::{estimate, EstimateReport};
use crate::model::InputConfig;
use serde::Serialize;
use std::collections::BTreeMap;

/// A concurrency assignment evaluated by the planner.
#[derive(Debug, Clone, Serialize)]
pub struct Scenario {
    pub concurrency: BTreeMap<String, usize>,
    pub total_concurrency: u64,
    pub safe: bool,
    pub minimum_headroom_bytes: i128,
    pub infeasibility: Vec<String>,
    pub estimate: EstimateReport,
}

/// Ranked results from a bounded search over per-workload concurrency levels.
#[derive(Debug, Clone, Serialize)]
pub struct ScenarioReport {
    pub scenarios: Vec<Scenario>,
    pub best_safe: Option<Scenario>,
    pub search_truncated: bool,
}

/// Evaluate concurrency combinations from one request per workload through each
/// workload's configured maximum. Results are ranked by safety, admitted request
/// count, then minimum per-device headroom.
pub fn analyze(input: &InputConfig, max_scenarios: usize) -> Result<ScenarioReport, String> {
    if max_scenarios == 0 {
        return Err("max_scenarios must be positive".to_owned());
    }
    input.validate().map_err(|errors| errors.join("; "))?;

    let mut scenarios = Vec::new();
    let mut concurrency = BTreeMap::new();
    enumerate(input, 0, &mut concurrency, max_scenarios, &mut scenarios)?;

    let full_count = input.workloads.iter().try_fold(1_u128, |count, workload| {
        count.checked_mul(u128::from(workload.concurrency))
    });
    let search_truncated = match full_count {
        Some(count) => count > scenarios.len() as u128,
        None => true,
    };

    scenarios.sort_by(|left, right| {
        right
            .safe
            .cmp(&left.safe)
            .then_with(|| right.total_concurrency.cmp(&left.total_concurrency))
            .then_with(|| {
                right
                    .minimum_headroom_bytes
                    .cmp(&left.minimum_headroom_bytes)
            })
            .then_with(|| left.concurrency.cmp(&right.concurrency))
    });
    let best_safe = scenarios.iter().find(|scenario| scenario.safe).cloned();
    Ok(ScenarioReport {
        scenarios,
        best_safe,
        search_truncated,
    })
}

fn enumerate(
    input: &InputConfig,
    workload_index: usize,
    concurrency: &mut BTreeMap<String, usize>,
    max_scenarios: usize,
    scenarios: &mut Vec<Scenario>,
) -> Result<(), String> {
    if scenarios.len() >= max_scenarios {
        return Ok(());
    }
    if workload_index == input.workloads.len() {
        let estimate = estimate(input, concurrency).map_err(|error| error.to_string())?;
        let total_concurrency = concurrency.values().map(|value| *value as u64).sum();
        let minimum_headroom_bytes = estimate
            .devices
            .iter()
            .map(|device| device.headroom_bytes)
            .min()
            .unwrap_or(i128::MAX);
        let infeasibility = estimate
            .devices
            .iter()
            .filter(|device| device.headroom_bytes < 0)
            .map(|device| {
                format!(
                    "device `{}` exceeds capacity by {} bytes; limiting component is {}",
                    device.device_id,
                    device.headroom_bytes.unsigned_abs(),
                    device.limiting_component
                )
            })
            .collect();
        scenarios.push(Scenario {
            concurrency: concurrency.clone(),
            total_concurrency,
            safe: estimate.safe,
            minimum_headroom_bytes,
            infeasibility,
            estimate,
        });
        return Ok(());
    }

    let workload = &input.workloads[workload_index];
    for level in (1..=workload.concurrency).rev() {
        concurrency.insert(workload.id.clone(), level as usize);
        enumerate(
            input,
            workload_index + 1,
            concurrency,
            max_scenarios,
            scenarios,
        )?;
        if scenarios.len() >= max_scenarios {
            break;
        }
    }
    concurrency.remove(&workload.id);
    Ok(())
}
