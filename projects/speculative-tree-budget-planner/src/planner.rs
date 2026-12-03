//! Bounded enumeration, resource feasibility, objective reporting, and sensitivity analysis.

use crate::model::{HardwareCosts, ModelError, TreeConfig, WorkEstimate, Workload};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;

const MAX_SEARCH_CANDIDATES: u64 = 20_000;
const MAX_SEARCH_STEPS: u128 = 2_000_000;
const VERIFIER_THROUGHPUT_FACTORS: [f64; 5] = [0.5, 0.75, 1.0, 1.25, 1.5];

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PlanRequest {
    pub workload: Workload,
    pub hardware: HardwareCosts,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct CompareRequest {
    pub workload: Workload,
    pub budgets: Vec<BudgetScenario>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct BudgetScenario {
    pub name: String,
    pub hardware: HardwareCosts,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct CandidateResult {
    pub config: TreeConfig,
    pub feasible: bool,
    pub infeasible_reason: Option<String>,
    pub estimate: Option<WorkEstimate>,
    pub objective: Option<ObjectiveComponents>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
pub struct ObjectiveComponents {
    pub expected_accepted_tokens_per_cycle: f64,
    /// Includes one target-model correction or bonus token per verification cycle.
    pub expected_output_tokens_per_cycle: f64,
    pub cycle_latency_ms: f64,
    pub accepted_tokens_per_second: f64,
    pub output_tokens_per_second: f64,
    pub baseline_tokens_per_second: f64,
    pub speedup_vs_single_token_decode: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SensitivityPoint {
    pub value: f64,
    pub selected_config: Option<TreeConfig>,
    pub output_tokens_per_second: Option<f64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SensitivityAnalysis {
    /// Re-optimized plans at accuracy values near and including the input value.
    pub draft_accuracy: Vec<SensitivityPoint>,
    /// Re-optimized plans at verifier throughput multipliers around the input value.
    pub verifier_tokens_per_second: Vec<SensitivityPoint>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PlanReport {
    pub configurations_examined: u64,
    pub feasible_configurations: u64,
    pub memory_infeasible_configurations: u64,
    pub calculation_infeasible_configurations: u64,
    pub selected: Option<CandidateResult>,
    pub pareto_front: Vec<CandidateResult>,
    /// All configurations in depth-major, branching-minor order.
    pub candidates: Vec<CandidateResult>,
    pub sensitivity: SensitivityAnalysis,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct BudgetResult {
    pub name: String,
    pub hardware: HardwareCosts,
    pub plan: PlanReport,
    /// Relative to the first listed budget, when both plans have positive throughput.
    pub throughput_change_percent_vs_reference: Option<f64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct BudgetComparisonReport {
    pub reference_budget: Option<String>,
    pub budgets: Vec<BudgetResult>,
}

/// Optimize expected output-token throughput over every bounded depth/branching pair.
pub fn plan(workload: &Workload, hardware: &HardwareCosts) -> Result<PlanReport, PlanningError> {
    workload.validate()?;
    hardware.validate()?;
    let main = search_once(workload, hardware)?;
    let sensitivity = sensitivity(workload, hardware)?;
    Ok(PlanReport {
        configurations_examined: main.configurations_examined,
        feasible_configurations: main.feasible_configurations,
        memory_infeasible_configurations: main.memory_infeasible_configurations,
        calculation_infeasible_configurations: main.calculation_infeasible_configurations,
        selected: main.selected,
        pareto_front: main.pareto_front,
        candidates: main.candidates,
        sensitivity,
    })
}

/// Plan each supplied hardware budget and compare its selected throughput with the first budget.
pub fn compare_budgets(
    workload: &Workload,
    budgets: &[BudgetScenario],
) -> Result<BudgetComparisonReport, PlanningError> {
    workload.validate()?;
    if budgets.is_empty() {
        return Err(PlanningError::InvalidRequest(
            "at least one budget must be provided".to_owned(),
        ));
    }
    let mut names = HashSet::with_capacity(budgets.len());
    for budget in budgets {
        if budget.name.trim().is_empty() {
            return Err(PlanningError::InvalidRequest(
                "budget names must not be empty".to_owned(),
            ));
        }
        if !names.insert(budget.name.as_str()) {
            return Err(PlanningError::InvalidRequest(format!(
                "duplicate budget name {:?}",
                budget.name
            )));
        }
        budget.hardware.validate()?;
    }

    let reference_name = budgets.first().map(|budget| budget.name.clone());
    let reference_rate = search_once(workload, &budgets[0].hardware)?
        .selected
        .and_then(|candidate| {
            candidate
                .objective
                .map(|objective| objective.output_tokens_per_second)
        });

    let mut results = Vec::with_capacity(budgets.len());
    for budget in budgets {
        let report = plan(workload, &budget.hardware)?;
        let rate = report
            .selected
            .as_ref()
            .and_then(|candidate| candidate.objective)
            .map(|objective| objective.output_tokens_per_second);
        let throughput_change_percent_vs_reference = match (reference_rate, rate) {
            (Some(reference), Some(current)) if reference > 0.0 => {
                Some((current / reference - 1.0) * 100.0)
            }
            _ => None,
        };
        results.push(BudgetResult {
            name: budget.name.clone(),
            hardware: budget.hardware.clone(),
            plan: report,
            throughput_change_percent_vs_reference,
        });
    }
    Ok(BudgetComparisonReport {
        reference_budget: reference_name,
        budgets: results,
    })
}

struct SearchResult {
    configurations_examined: u64,
    feasible_configurations: u64,
    memory_infeasible_configurations: u64,
    calculation_infeasible_configurations: u64,
    selected: Option<CandidateResult>,
    pareto_front: Vec<CandidateResult>,
    candidates: Vec<CandidateResult>,
}

fn search_once(
    workload: &Workload,
    hardware: &HardwareCosts,
) -> Result<SearchResult, PlanningError> {
    let candidate_count = u64::from(workload.max_depth)
        .checked_mul(u64::from(workload.max_branching))
        .ok_or(PlanningError::SearchBoundOverflow)?;
    if candidate_count > MAX_SEARCH_CANDIDATES {
        return Err(PlanningError::SearchTooLarge {
            requested: candidate_count,
            maximum: MAX_SEARCH_CANDIDATES,
        });
    }
    let depth = u128::from(workload.max_depth);
    let estimated_steps = depth
        .checked_mul(depth + 1)
        .and_then(|steps| steps.checked_div(2))
        .and_then(|steps| steps.checked_mul(u128::from(workload.max_branching)))
        .ok_or(PlanningError::SearchBoundOverflow)?;
    if estimated_steps > MAX_SEARCH_STEPS {
        return Err(PlanningError::SearchWorkTooLarge {
            requested_steps: estimated_steps,
            maximum_steps: MAX_SEARCH_STEPS,
        });
    }

    let baseline_rate = baseline_tokens_per_second(workload, hardware)?;
    let mut candidates = Vec::with_capacity(candidate_count as usize);
    let mut feasible_configurations = 0;
    let mut memory_infeasible_configurations = 0;
    let mut calculation_infeasible_configurations = 0;

    for depth in 1..=workload.max_depth {
        for branching in 1..=workload.max_branching {
            let config = TreeConfig { depth, branching };
            match WorkEstimate::calculate(workload, hardware, config) {
                Ok(estimate) if estimate.fits_memory(hardware) => {
                    let objective = objective_components(estimate, baseline_rate)?;
                    candidates.push(CandidateResult {
                        config,
                        feasible: true,
                        infeasible_reason: None,
                        estimate: Some(estimate),
                        objective: Some(objective),
                    });
                    feasible_configurations += 1;
                }
                Ok(estimate) => {
                    memory_infeasible_configurations += 1;
                    candidates.push(CandidateResult {
                        config,
                        feasible: false,
                        infeasible_reason: Some(format!(
                            "requires {} KV bytes, budget is {} bytes",
                            estimate.kv_memory_bytes, hardware.memory_limit_bytes
                        )),
                        estimate: Some(estimate),
                        objective: None,
                    });
                }
                Err(error) => {
                    calculation_infeasible_configurations += 1;
                    candidates.push(CandidateResult {
                        config,
                        feasible: false,
                        infeasible_reason: Some(error.to_string()),
                        estimate: None,
                        objective: None,
                    });
                }
            }
        }
    }

    let mut feasible: Vec<CandidateResult> = candidates
        .iter()
        .filter(|candidate| candidate.feasible)
        .cloned()
        .collect();
    feasible.sort_by(compare_objectives);
    let selected = feasible.first().cloned();
    let pareto_front = build_pareto_front(&feasible);

    Ok(SearchResult {
        configurations_examined: candidate_count,
        feasible_configurations,
        memory_infeasible_configurations,
        calculation_infeasible_configurations,
        selected,
        pareto_front,
        candidates,
    })
}

fn objective_components(
    estimate: WorkEstimate,
    baseline_rate: f64,
) -> Result<ObjectiveComponents, PlanningError> {
    let cycle_seconds = estimate.latency.total_ms / 1_000.0;
    let accepted_tokens_per_second = estimate.expected_accepted_tokens / cycle_seconds;
    let expected_output_tokens_per_cycle = estimate.expected_accepted_tokens + 1.0;
    let output_tokens_per_second = expected_output_tokens_per_cycle / cycle_seconds;
    let speedup_vs_single_token_decode = output_tokens_per_second / baseline_rate;
    if !accepted_tokens_per_second.is_finite()
        || !output_tokens_per_second.is_finite()
        || !speedup_vs_single_token_decode.is_finite()
    {
        return Err(PlanningError::NonFiniteObjective);
    }
    Ok(ObjectiveComponents {
        expected_accepted_tokens_per_cycle: estimate.expected_accepted_tokens,
        expected_output_tokens_per_cycle,
        cycle_latency_ms: estimate.latency.total_ms,
        accepted_tokens_per_second,
        output_tokens_per_second,
        baseline_tokens_per_second: baseline_rate,
        speedup_vs_single_token_decode,
    })
}

fn baseline_tokens_per_second(
    workload: &Workload,
    hardware: &HardwareCosts,
) -> Result<f64, PlanningError> {
    let context_bytes = workload
        .context_tokens
        .checked_mul(workload.kv_bytes_per_token)
        .ok_or(ModelError::ArithmeticOverflow("baseline context KV bytes"))?;
    let compute_ms = 1_000.0 / hardware.verifier_tokens_per_second;
    let memory_ms = context_bytes as f64 / hardware.memory_bandwidth_bytes_per_second * 1_000.0;
    let latency_ms = hardware.verifier_launch_latency_ms + compute_ms.max(memory_ms);
    let rate = 1_000.0 / latency_ms;
    if !rate.is_finite() || rate <= 0.0 {
        return Err(PlanningError::NonFiniteObjective);
    }
    Ok(rate)
}

fn build_pareto_front(feasible: &[CandidateResult]) -> Vec<CandidateResult> {
    let mut by_latency = feasible.to_vec();
    by_latency.sort_by(|left, right| {
        let left_estimate = left.estimate.expect("feasible candidates have estimates");
        let right_estimate = right.estimate.expect("feasible candidates have estimates");
        left_estimate
            .latency
            .total_ms
            .total_cmp(&right_estimate.latency.total_ms)
            .then_with(|| {
                right_estimate
                    .expected_accepted_tokens
                    .total_cmp(&left_estimate.expected_accepted_tokens)
            })
            .then_with(|| left.config.depth.cmp(&right.config.depth))
            .then_with(|| left.config.branching.cmp(&right.config.branching))
    });

    let mut frontier = Vec::new();
    let mut previous_latency_max_yield: Option<f64> = None;
    let mut group_start = 0;
    while group_start < by_latency.len() {
        let group_latency = by_latency[group_start]
            .estimate
            .expect("feasible candidates have estimates")
            .latency
            .total_ms;
        let mut group_end = group_start + 1;
        while group_end < by_latency.len()
            && by_latency[group_end]
                .estimate
                .expect("feasible candidates have estimates")
                .latency
                .total_ms
                .total_cmp(&group_latency)
                .is_eq()
        {
            group_end += 1;
        }

        let group_best_yield = by_latency[group_start]
            .estimate
            .expect("feasible candidates have estimates")
            .expected_accepted_tokens;
        let dominated_by_faster = previous_latency_max_yield
            .is_some_and(|previous_yield| previous_yield >= group_best_yield);
        if !dominated_by_faster {
            frontier.extend(
                by_latency[group_start..group_end]
                    .iter()
                    .take_while(|candidate| {
                        candidate
                            .estimate
                            .expect("feasible candidates have estimates")
                            .expected_accepted_tokens
                            .total_cmp(&group_best_yield)
                            .is_eq()
                    })
                    .cloned(),
            );
        }
        previous_latency_max_yield = Some(
            previous_latency_max_yield
                .map_or(group_best_yield, |previous| previous.max(group_best_yield)),
        );
        group_start = group_end;
    }
    frontier
}

fn compare_objectives(left: &CandidateResult, right: &CandidateResult) -> std::cmp::Ordering {
    let left_objective = left.objective.expect("feasible candidates have objectives");
    let right_objective = right
        .objective
        .expect("feasible candidates have objectives");
    left_objective
        .output_tokens_per_second
        .total_cmp(&right_objective.output_tokens_per_second)
        .reverse()
        .then_with(|| {
            left_objective
                .cycle_latency_ms
                .total_cmp(&right_objective.cycle_latency_ms)
        })
        .then_with(|| {
            left.estimate
                .expect("feasible candidates have estimates")
                .kv_memory_bytes
                .cmp(
                    &right
                        .estimate
                        .expect("feasible candidates have estimates")
                        .kv_memory_bytes,
                )
        })
        .then_with(|| left.config.depth.cmp(&right.config.depth))
        .then_with(|| left.config.branching.cmp(&right.config.branching))
}

fn sensitivity(
    workload: &Workload,
    hardware: &HardwareCosts,
) -> Result<SensitivityAnalysis, PlanningError> {
    let accuracy_values = unique_sorted([
        (workload.draft_accuracy - 0.2).max(0.0),
        (workload.draft_accuracy - 0.1).max(0.0),
        workload.draft_accuracy,
        (workload.draft_accuracy + 0.1).min(1.0),
        (workload.draft_accuracy + 0.2).min(1.0),
    ]);
    let mut draft_accuracy = Vec::with_capacity(accuracy_values.len());
    for value in accuracy_values {
        let mut changed_workload = workload.clone();
        changed_workload.draft_accuracy = value;
        draft_accuracy.push(sensitivity_point(value, &changed_workload, hardware)?);
    }

    let mut verifier_tokens_per_second = Vec::with_capacity(VERIFIER_THROUGHPUT_FACTORS.len());
    for factor in VERIFIER_THROUGHPUT_FACTORS {
        let value = hardware.verifier_tokens_per_second * factor;
        if !value.is_finite() || value <= 0.0 {
            continue;
        }
        let mut changed_hardware = hardware.clone();
        changed_hardware.verifier_tokens_per_second = value;
        verifier_tokens_per_second.push(sensitivity_point(value, workload, &changed_hardware)?);
    }

    Ok(SensitivityAnalysis {
        draft_accuracy,
        verifier_tokens_per_second,
    })
}

fn sensitivity_point(
    value: f64,
    workload: &Workload,
    hardware: &HardwareCosts,
) -> Result<SensitivityPoint, PlanningError> {
    let result = search_once(workload, hardware)?;
    let output_tokens_per_second = result
        .selected
        .as_ref()
        .and_then(|candidate| candidate.objective)
        .map(|objective| objective.output_tokens_per_second);
    let selected_config = result.selected.map(|candidate| candidate.config);
    Ok(SensitivityPoint {
        value,
        selected_config,
        output_tokens_per_second,
    })
}

fn unique_sorted<const N: usize>(values: [f64; N]) -> Vec<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted.dedup_by(|left, right| left.total_cmp(right).is_eq());
    sorted
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlanningError {
    Model(ModelError),
    InvalidRequest(String),
    SearchBoundOverflow,
    SearchTooLarge {
        requested: u64,
        maximum: u64,
    },
    SearchWorkTooLarge {
        requested_steps: u128,
        maximum_steps: u128,
    },
    NonFiniteObjective,
}

impl From<ModelError> for PlanningError {
    fn from(error: ModelError) -> Self {
        Self::Model(error)
    }
}

impl fmt::Display for PlanningError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Model(error) => write!(formatter, "{error}"),
            Self::InvalidRequest(message) => formatter.write_str(message),
            Self::SearchBoundOverflow => formatter.write_str("search candidate count overflowed"),
            Self::SearchTooLarge { requested, maximum } => write!(
                formatter,
                "search requests {requested} configurations, maximum is {maximum}"
            ),
            Self::SearchWorkTooLarge {
                requested_steps,
                maximum_steps,
            } => write!(
                formatter,
                "search estimates {requested_steps} tree-level calculations, maximum is {maximum_steps}"
            ),
            Self::NonFiniteObjective => formatter.write_str("non-finite objective estimate"),
        }
    }
}

impl std::error::Error for PlanningError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Workload, HardwareCosts) {
        (
            Workload {
                max_depth: 2,
                max_branching: 2,
                draft_accuracy: 0.5,
                context_tokens: 4,
                kv_bytes_per_token: 10,
            },
            HardwareCosts {
                memory_limit_bytes: 1_000,
                draft_tokens_per_second: 1_000.0,
                verifier_tokens_per_second: 1_000.0,
                memory_bandwidth_bytes_per_second: 100_000.0,
                draft_launch_latency_ms: 1.0,
                verifier_launch_latency_ms: 1.0,
            },
        )
    }

    #[test]
    fn small_tree_matches_independent_work_and_latency_calculation() {
        let (workload, hardware) = fixture();
        let estimate = WorkEstimate::calculate(
            &workload,
            &hardware,
            TreeConfig {
                depth: 2,
                branching: 2,
            },
        )
        .unwrap();
        assert_eq!(estimate.node_count, 6);
        assert!((estimate.expected_accepted_tokens - 1.3125).abs() < 1e-12);
        assert_eq!(estimate.kv_memory_bytes, 100);
        assert_eq!(estimate.verifier_read_bytes, 340);
        assert!((estimate.latency.total_ms - 15.0).abs() < 1e-12);
    }

    #[test]
    fn search_explains_memory_limits_and_keeps_only_nondominated_frontier() {
        let (workload, mut hardware) = fixture();
        hardware.memory_limit_bytes = 49;
        let report = plan(&workload, &hardware).unwrap();
        assert_eq!(report.configurations_examined, 4);
        assert_eq!(report.memory_infeasible_configurations, 4);
        assert_eq!(report.feasible_configurations, 0);
        assert!(report.selected.is_none());
        assert!(report
            .candidates
            .iter()
            .all(|candidate| candidate.infeasible_reason.is_some()));

        hardware.memory_limit_bytes = 1_000;
        let report = plan(&workload, &hardware).unwrap();
        let selected = report.selected.as_ref().unwrap();
        assert!(selected.feasible);
        assert!(selected.estimate.unwrap().kv_memory_bytes <= hardware.memory_limit_bytes);
        for candidate in &report.pareto_front {
            let estimate = candidate.estimate.unwrap();
            assert!(!report.candidates.iter().any(|other| {
                let Some(other_estimate) = other.estimate else {
                    return false;
                };
                other.feasible
                    && other.config != candidate.config
                    && other_estimate.expected_accepted_tokens >= estimate.expected_accepted_tokens
                    && other_estimate.latency.total_ms <= estimate.latency.total_ms
                    && (other_estimate.expected_accepted_tokens > estimate.expected_accepted_tokens
                        || other_estimate.latency.total_ms < estimate.latency.total_ms)
            }));
        }
    }

    #[test]
    fn sensitivity_reoptimizes_and_overflow_or_search_bounds_are_reported() {
        let (workload, hardware) = fixture();
        let report = plan(&workload, &hardware).unwrap();
        assert!(report.sensitivity.draft_accuracy.len() >= 3);
        assert_eq!(report.sensitivity.verifier_tokens_per_second.len(), 5);

        let mut zero_accuracy = workload.clone();
        zero_accuracy.draft_accuracy = 0.0;
        let zero_report = plan(&zero_accuracy, &hardware).unwrap();
        let zero_objective = zero_report.selected.unwrap().objective.unwrap();
        assert_eq!(zero_objective.expected_accepted_tokens_per_cycle, 0.0);
        assert!(zero_objective.output_tokens_per_second > 0.0);

        let mut too_large = workload.clone();
        too_large.max_depth = 1_000;
        too_large.max_branching = 100;
        assert!(matches!(
            plan(&too_large, &hardware),
            Err(PlanningError::SearchTooLarge { .. })
        ));

        let mut too_deep = workload.clone();
        too_deep.max_depth = 2_000;
        too_deep.max_branching = 1;
        assert!(matches!(
            plan(&too_deep, &hardware),
            Err(PlanningError::SearchWorkTooLarge { .. })
        ));

        assert!(matches!(
            crate::model::tree_work(
                TreeConfig {
                    depth: u32::MAX,
                    branching: u32::MAX,
                },
                1,
                1,
            ),
            Err(ModelError::ArithmeticOverflow(_))
        ));
    }

    #[test]
    fn compare_reports_resource_budget_deltas_deterministically() {
        let (workload, hardware) = fixture();
        let mut tight = hardware.clone();
        tight.memory_limit_bytes = 50;
        let budgets = [
            BudgetScenario {
                name: "reference".to_owned(),
                hardware,
            },
            BudgetScenario {
                name: "tight".to_owned(),
                hardware: tight,
            },
        ];
        let report = compare_budgets(&workload, &budgets).unwrap();
        assert_eq!(report.reference_budget.as_deref(), Some("reference"));
        assert_eq!(
            report.budgets[0].throughput_change_percent_vs_reference,
            Some(0.0)
        );
        assert!(report.budgets[1]
            .throughput_change_percent_vs_reference
            .is_some());
        assert_eq!(
            report.budgets[1]
                .plan
                .selected
                .as_ref()
                .map(|candidate| candidate.config),
            Some(TreeConfig {
                depth: 1,
                branching: 1
            })
        );
    }
}
