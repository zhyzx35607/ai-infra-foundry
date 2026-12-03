use crate::expr::Expr;
use crate::extract::{expression_cost, extract, CostModel};
use crate::rewrite::{saturate, Limits, StopReason};
use crate::EGraph;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct VerifyConfig {
    pub seed: u64,
    pub expressions: usize,
    pub assignments: usize,
    pub max_enodes: usize,
}

#[derive(Clone, Debug, Default)]
pub struct VerifyReport {
    pub expressions: usize,
    pub assignments_checked: usize,
    pub total_enodes: usize,
    pub max_enodes_observed: usize,
    pub total_iterations: usize,
    pub saturated: usize,
    pub node_limited: usize,
    pub iteration_limited: usize,
    pub time_limited: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VerifyError {
    InvalidConfig(String),
    Optimization(String),
    InconsistentGraph(String),
    EquivalenceMismatch {
        expression: String,
        assignment: String,
        original: i64,
        extracted: i64,
    },
    CostIncreased {
        expression: String,
        original_cost: u64,
        extracted_cost: u64,
    },
    NodeBoundExceeded {
        actual: usize,
        limit: usize,
    },
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(message)
            | Self::Optimization(message)
            | Self::InconsistentGraph(message) => f.write_str(message),
            Self::EquivalenceMismatch {
                expression,
                assignment,
                original,
                extracted,
            } => write!(
                f,
                "semantic mismatch for {expression} with {assignment}: {original} != {extracted}"
            ),
            Self::CostIncreased {
                expression,
                original_cost,
                extracted_cost,
            } => write!(
                f,
                "extracted cost increased for {expression}: {extracted_cost} > {original_cost}"
            ),
            Self::NodeBoundExceeded { actual, limit } => {
                write!(f, "e-node bound exceeded: {actual} > {limit}")
            }
        }
    }
}

impl std::error::Error for VerifyError {}

pub fn verify(config: VerifyConfig) -> Result<VerifyReport, VerifyError> {
    if config.max_enodes == 0 && config.expressions > 0 {
        return Err(VerifyError::InvalidConfig(
            "max-enodes must be positive".into(),
        ));
    }
    let costs = CostModel::default();
    let mut rng = Rng(if config.seed == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        config.seed
    });
    let mut report = VerifyReport::default();
    for _ in 0..config.expressions {
        let source = random_expression(&mut rng, 3);
        let mut graph = EGraph::default();
        let root = graph
            .add_expr_limited(&source, Some(config.max_enodes))
            .map_err(|_| {
                VerifyError::Optimization("generated source exceeded max-enodes".into())
            })?;
        graph.rebuild();
        let stats = saturate(
            &mut graph,
            root,
            Limits {
                max_enodes: config.max_enodes,
                max_iterations: 18,
                time_limit: Duration::from_millis(50),
            },
        );
        graph
            .check_consistency()
            .map_err(VerifyError::InconsistentGraph)?;
        if stats.enodes > config.max_enodes {
            return Err(VerifyError::NodeBoundExceeded {
                actual: stats.enodes,
                limit: config.max_enodes,
            });
        }
        let extracted = extract(&graph, root, costs)
            .map_err(|error| VerifyError::Optimization(error.to_string()))?;
        let original_cost = expression_cost(&source, costs)
            .map_err(|error| VerifyError::Optimization(error.to_string()))?;
        if extracted.cost > original_cost {
            return Err(VerifyError::CostIncreased {
                expression: source.to_string(),
                original_cost,
                extracted_cost: extracted.cost,
            });
        }
        for assignment_index in 0..config.assignments {
            let assignment = HashMap::from([
                ("x".to_owned(), rng.value(assignment_index)),
                ("y".to_owned(), rng.value(assignment_index + 1)),
                ("z".to_owned(), rng.value(assignment_index + 2)),
            ]);
            let original_value = source
                .eval(&assignment)
                .map_err(|error| VerifyError::Optimization(error.to_string()))?;
            let extracted_value = extracted
                .expr
                .eval(&assignment)
                .map_err(|error| VerifyError::Optimization(error.to_string()))?;
            if original_value != extracted_value {
                let assignment_text = format!(
                    "x={}, y={}, z={}",
                    assignment["x"], assignment["y"], assignment["z"]
                );
                return Err(VerifyError::EquivalenceMismatch {
                    expression: source.to_string(),
                    assignment: assignment_text,
                    original: original_value,
                    extracted: extracted_value,
                });
            }
            report.assignments_checked += 1;
        }
        report.expressions += 1;
        report.total_enodes += stats.enodes;
        report.max_enodes_observed = report.max_enodes_observed.max(stats.enodes);
        report.total_iterations += stats.iterations;
        match stats.reason {
            StopReason::Saturated => report.saturated += 1,
            StopReason::NodeLimit => report.node_limited += 1,
            StopReason::IterationLimit => report.iteration_limited += 1,
            StopReason::TimeLimit => report.time_limited += 1,
        }
    }
    Ok(report)
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn below(&mut self, upper: u64) -> u64 {
        self.next() % upper
    }

    fn value(&mut self, index: usize) -> i64 {
        const EDGES: [i64; 8] = [i64::MIN, i64::MIN + 1, -1, 0, 1, 2, i64::MAX - 1, i64::MAX];
        if index.is_multiple_of(5) {
            EDGES[self.below(EDGES.len() as u64) as usize]
        } else {
            self.next() as i64
        }
    }
}

fn random_expression(rng: &mut Rng, depth: usize) -> Expr {
    if depth == 0 || rng.below(5) == 0 {
        return match rng.below(4) {
            0 => Expr::Var(["x", "y", "z"][rng.below(3) as usize].into()),
            1 => Expr::Const([0, 1, -1, i64::MIN, i64::MAX][rng.below(5) as usize]),
            2 => Expr::Const(rng.next() as i64),
            _ => Expr::Const(2),
        };
    }
    match rng.below(8) {
        0 => Expr::Add(
            Box::new(random_expression(rng, depth - 1)),
            Box::new(Expr::Const(0)),
        ),
        1 => Expr::Mul(
            Box::new(random_expression(rng, depth - 1)),
            Box::new(Expr::Const(1)),
        ),
        2 => Expr::Mul(
            Box::new(random_expression(rng, depth - 1)),
            Box::new(Expr::Const(0)),
        ),
        3 => Expr::Neg(Box::new(random_expression(rng, depth - 1))),
        4 | 5 => Expr::Add(
            Box::new(random_expression(rng, depth - 1)),
            Box::new(random_expression(rng, depth - 1)),
        ),
        _ => Expr::Mul(
            Box::new(random_expression(rng, depth - 1)),
            Box::new(random_expression(rng, depth - 1)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_workloads_are_reproducible_and_check_cost_and_semantics() {
        let config = VerifyConfig {
            seed: 144,
            expressions: 30,
            assignments: 12,
            max_enodes: 2_000,
        };
        let first = verify(config).unwrap();
        let second = verify(config).unwrap();
        assert_eq!(first.expressions, 30);
        assert_eq!(first.assignments_checked, 360);
        for report in [&first, &second] {
            assert!(report.max_enodes_observed <= config.max_enodes);
            assert_eq!(
                report.saturated
                    + report.node_limited
                    + report.iteration_limited
                    + report.time_limited,
                config.expressions
            );
        }
    }
}
