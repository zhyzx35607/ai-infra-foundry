mod cost;
pub mod legality;
pub mod model;

use crate::cost::estimate;
use crate::legality::{check_edge, RejectedCombination};
use crate::model::Program;
use serde::{Deserialize, Serialize};

pub use crate::cost::{FusionCost, RegisterPressureRisk};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AnalysisReport {
    pub version: u32,
    pub assumptions: Vec<String>,
    pub candidates: Vec<FusionCandidate>,
    pub rejected_combinations: Vec<RejectedCombination>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FusionCandidate {
    pub operators: Vec<String>,
    pub cost: FusionCost,
}

pub fn analyze(program: &Program) -> Result<AnalysisReport, String> {
    let index = program.index()?;
    let mut candidates = Vec::new();
    let mut rejected_combinations = Vec::new();
    let edge_reasons = program
        .operators
        .windows(2)
        .map(|pair| check_edge(program, &index, &pair[0], &pair[1]))
        .collect::<Vec<_>>();

    for (pair, reasons) in program.operators.windows(2).zip(&edge_reasons) {
        if !reasons.is_empty() {
            rejected_combinations.push(RejectedCombination {
                producer: pair[0].id.clone(),
                consumer: pair[1].id.clone(),
                reasons: reasons.clone(),
            });
        }
    }

    for start in 0..program.operators.len() {
        for end in start + 2..=program.operators.len() {
            if !edge_reasons[end - 2].is_empty() {
                break;
            }
            let group = &program.operators[start..end];
            let group_refs = group.iter().collect::<Vec<_>>();
            candidates.push(FusionCandidate {
                operators: group.iter().map(|operator| operator.id.clone()).collect(),
                cost: estimate(&group_refs, &index)?,
            });
        }
    }

    candidates.sort_by(|left, right| {
        right
            .cost
            .global_memory_bytes_saved
            .cmp(&left.cost.global_memory_bytes_saved)
            .then_with(|| right.cost.launches_saved.cmp(&left.cost.launches_saved))
            .then_with(|| left.operators.cmp(&right.operators))
    });
    rejected_combinations.sort_by(|left, right| {
        left.producer
            .cmp(&right.producer)
            .then_with(|| left.consumer.cmp(&right.consumer))
            .then_with(|| {
                left.reasons
                    .iter()
                    .map(|reason| (&reason.code, &reason.detail))
                    .cmp(
                        right
                            .reasons
                            .iter()
                            .map(|reason| (&reason.code, &reason.detail)),
                    )
            })
    });

    Ok(AnalysisReport {
        version: 1,
        assumptions: vec![
            "Tensor dimensions are static upper bounds and element sizes are bytes.".into(),
            "Broadcast pointwise reads are counted once per output element.".into(),
            "Fusion removes intermediate stores and consumer reads for single-consumer chains.".into(),
            "Live values use a 128-thread tile and at most four values per thread per tensor.".into(),
            "Register-pressure risk is low through 8 values, moderate through 16, and high above 16.".into(),
        ],
        candidates,
        rejected_combinations,
    })
}
