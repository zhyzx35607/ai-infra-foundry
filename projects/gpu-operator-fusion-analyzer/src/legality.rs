use crate::model::{
    inferred_output_shape, AccessMode, Operator, OperatorKind, Program, ProgramIndex, SideEffect,
    SyncScope,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LegalityReason {
    pub code: String,
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RejectedCombination {
    pub producer: String,
    pub consumer: String,
    pub reasons: Vec<LegalityReason>,
}

pub fn check_edge(
    program: &Program,
    index: &ProgramIndex<'_>,
    producer: &Operator,
    consumer: &Operator,
) -> Vec<LegalityReason> {
    let mut reasons = Vec::new();
    let output = producer.output.as_str();
    let connected = consumer.inputs.iter().any(|input| input.value == output);
    if !connected {
        reasons.push(reason(
            "no_dependency",
            format!(
                "{} does not consume an output of {}",
                consumer.id, producer.id
            ),
        ));
        return reasons;
    }

    if matches!(producer.kind, OperatorKind::Reduction { .. })
        || matches!(consumer.kind, OperatorKind::Reduction { .. })
    {
        reasons.push(reason(
            "reduction_boundary",
            "reductions require a separate scheduling and synchronization model".into(),
        ));
    } else if !matches!(producer.kind, OperatorKind::Pointwise)
        || !matches!(consumer.kind, OperatorKind::Pointwise)
    {
        reasons.push(reason(
            "operator_boundary",
            "only pointwise producer-consumer edges are eligible for fusion".into(),
        ));
    }

    for operator in [producer, consumer] {
        match inferred_output_shape(operator, index) {
            Ok(shape) => {
                let declared = index.values[operator.output.as_str()];
                if shape != declared.shape {
                    reasons.push(reason(
                        "shape_mismatch",
                        format!(
                            "{} declares output shape {:?}, inferred {:?}",
                            operator.id, declared.shape.dimensions, shape.dimensions
                        ),
                    ));
                }
            }
            Err(detail) => reasons.push(reason(
                "shape_mismatch",
                format!("{}: {detail}", operator.id),
            )),
        }
    }

    let producer_value = index.values[output];
    let consumer_output = index.values[consumer.output.as_str()];
    if producer_value.shape != consumer_output.shape {
        reasons.push(reason(
            "index_mapping_mismatch",
            "the producer result would be broadcast or reshaped inside the consumer".into(),
        ));
    }

    for operator in [producer, consumer] {
        for input in &operator.inputs {
            if let Some(expected) = &input.expected_layout {
                let actual = &index.values[input.value.as_str()].layout;
                if expected != actual {
                    reasons.push(reason(
                        "incompatible_layout",
                        format!(
                            "{} expects {:?} for {}, which has {:?}",
                            operator.id, expected, input.value, actual
                        ),
                    ));
                }
            }
        }
    }

    let output_consumers = index.consumers_by_value.get(output).map_or(0, Vec::len);
    if output_consumers != 1 {
        reasons.push(reason(
            "fan_out",
            format!("intermediate {} has {output_consumers} consumers", output),
        ));
    }
    if producer_value.observable {
        reasons.push(reason(
            "observable_intermediate",
            format!("intermediate {} is externally observable", output),
        ));
    }

    if producer.barrier != SyncScope::None || consumer.barrier != SyncScope::None {
        reasons.push(reason(
            "synchronization_barrier",
            "an explicit synchronization barrier separates the operators".into(),
        ));
    }

    if has_aliased_write(program, index, producer, consumer) {
        reasons.push(reason(
            "aliased_write",
            "a write access aliases another value used by the fusion group".into(),
        ));
    }
    if producer.side_effect != SideEffect::Pure || consumer.side_effect != SideEffect::Pure {
        reasons.push(reason(
            "side_effect_boundary",
            "side-effecting operators require their original ordering boundary".into(),
        ));
    }
    if producer
        .inputs
        .iter()
        .chain(&consumer.inputs)
        .any(|input| input.access != AccessMode::Read)
    {
        reasons.push(reason(
            "side_effect_boundary",
            "write or read-write operands are not eligible for fusion".into(),
        ));
    }

    reasons.sort_by(|left, right| {
        left.code
            .cmp(&right.code)
            .then_with(|| left.detail.cmp(&right.detail))
    });
    reasons.dedup();
    reasons
}

fn has_aliased_write(
    program: &Program,
    index: &ProgramIndex<'_>,
    producer: &Operator,
    consumer: &Operator,
) -> bool {
    let operators = [producer, consumer];
    let mut writes = Vec::new();
    for operator in operators {
        writes.push(operator.output.as_str());
        for input in &operator.inputs {
            if input.access.writes() {
                writes.push(input.value.as_str());
            }
        }
    }

    writes.into_iter().any(|written_value| {
        let Some(alias_set) = index.values[written_value].alias_set.as_deref() else {
            return false;
        };
        program
            .values
            .iter()
            .any(|value| value.id != written_value && value.alias_set.as_deref() == Some(alias_set))
    })
}

fn reason(code: &str, detail: String) -> LegalityReason {
    LegalityReason {
        code: code.into(),
        detail,
    }
}
