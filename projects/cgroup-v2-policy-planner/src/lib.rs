use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_FILE_BYTES: usize = 64 * 1024;
pub const MAX_LINES: usize = 4096;
pub const MAX_LINE_BYTES: usize = 1024;

mod parser;
mod solver;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fixture {
    pub id: String,
    pub state: BTreeMap<String, String>,
    pub request: Request,
    #[serde(default)]
    pub controllers: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Request {
    pub memory_max: Option<u64>,
    pub memory_high: Option<u64>,
    pub cpu_quota: Option<u64>,
    pub cpu_period: Option<u64>,
    #[serde(default)]
    pub cpu_unlimited: bool,
    pub cpu_weight: Option<u64>,
    #[serde(default)]
    pub io_weights: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub field: String,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub sequence: usize,
    pub file: String,
    pub value: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub feasible: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub explanations: Vec<String>,
    pub actions: Vec<Action>,
    pub rollback_considerations: Vec<String>,
}

impl Fixture {
    pub fn plan(&self) -> Plan {
        solver::plan(self)
    }
}

#[cfg(test)]
mod tests {
    use super::Fixture;

    fn fixture(name: &str) -> Vec<Fixture> {
        let json = match name {
            "feasible" => include_str!("../fixtures/feasible.json"),
            "infeasible" => include_str!("../fixtures/infeasible.json"),
            "missing-controller" => include_str!("../fixtures/missing-controller.json"),
            "malformed" => include_str!("../fixtures/malformed.json"),
            _ => unreachable!(),
        };
        serde_json::from_str(json).unwrap_or_else(|error| panic!("fixture parses: {error}"))
    }

    #[test]
    fn fixture_plans_cover_feasible_and_rejected_requests() {
        let feasible = fixture("feasible");
        let plan = feasible[0].plan();
        assert!(plan.feasible);
        assert!(!plan.actions.is_empty());
        assert_eq!(plan, feasible[0].plan());

        let infeasible = fixture("infeasible")[0].plan();
        assert!(!infeasible.feasible);
        assert!(infeasible.actions.is_empty());
        assert!(infeasible
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == "infeasible"));

        let missing_controller = fixture("missing-controller")[0].plan();
        assert!(!missing_controller.feasible);
        assert!(missing_controller.actions.is_empty());
        assert!(missing_controller
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == "controller_unavailable"));

        let malformed = fixture("malformed")[0].plan();
        assert!(!malformed.feasible);
        assert!(malformed.actions.is_empty());
        assert!(malformed
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == "malformed"));
    }

    #[test]
    fn requested_policy_reports_missing_control_state() {
        let mut fixture = fixture("feasible").remove(0);
        fixture.state.remove("memory.current");

        let plan = fixture.plan();
        assert!(!plan.feasible);
        assert!(plan.actions.is_empty());
        assert!(
            plan.diagnostics
                .iter()
                .any(|diagnostic| diagnostic.field == "memory.current"
                    && diagnostic.kind == "missing")
        );
    }
}
