//! Bounded workload planning for tree-based speculative decoding.

pub mod model;
pub mod planner;

pub use model::{HardwareCosts, LatencyEstimate, ModelError, TreeConfig, WorkEstimate, Workload};
pub use planner::{
    compare_budgets, plan, BudgetComparisonReport, BudgetResult, BudgetScenario, CandidateResult,
    CompareRequest, ObjectiveComponents, PlanReport, PlanRequest, PlanningError,
    SensitivityAnalysis, SensitivityPoint,
};
