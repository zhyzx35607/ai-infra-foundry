use crate::model::{inferred_output_shape, AccessMode, Operator, OperatorKind, ProgramIndex};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const THREADS_PER_TILE: u64 = 128;
const MAX_VALUES_PER_THREAD: u64 = 4;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FusionCost {
    pub unfused_global_memory_bytes: u64,
    pub fused_global_memory_bytes: u64,
    pub global_memory_bytes_saved: u64,
    pub intermediate_materialization_bytes: u64,
    pub launches_before: usize,
    pub launches_after: usize,
    pub launches_saved: usize,
    pub estimated_peak_live_values_per_thread: u64,
    pub register_pressure_risk: RegisterPressureRisk,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RegisterPressureRisk {
    Low,
    Moderate,
    High,
}

pub fn estimate(group: &[&Operator], index: &ProgramIndex<'_>) -> Result<FusionCost, String> {
    let mut unfused_bytes = 0u64;
    for operator in group {
        unfused_bytes = unfused_bytes
            .checked_add(operator_traffic(operator, index)?)
            .ok_or("unfused memory traffic overflows u64")?;
    }

    let mut materialized_bytes = 0u64;
    for pair in group.windows(2) {
        let producer = pair[0];
        let consumer = pair[1];
        let output = index.values[producer.output.as_str()];
        let output_bytes = output
            .shape
            .byte_count(output.element_bytes)
            .ok_or("intermediate output byte count overflows u64")?;
        let read_bytes = consumer
            .inputs
            .iter()
            .filter(|input| input.value == producer.output && input.access != AccessMode::Write)
            .try_fold(0u64, |total, input| {
                let output_shape = inferred_output_shape(consumer, index).ok()?;
                let element_bytes = index.values[input.value.as_str()].element_bytes;
                total.checked_add(output_shape.byte_count(element_bytes)?)
            })
            .ok_or("intermediate read byte count overflows u64")?;
        materialized_bytes = materialized_bytes
            .checked_add(output_bytes)
            .and_then(|total| total.checked_add(read_bytes))
            .ok_or("materialization byte count overflows u64")?;
    }

    let fused_bytes = unfused_bytes
        .checked_sub(materialized_bytes)
        .ok_or("materialization traffic exceeds unfused traffic")?;
    let peak_live = estimate_peak_live_values(group, index)?;
    let launches_before = group.len();
    let launches_after = 1;
    Ok(FusionCost {
        unfused_global_memory_bytes: unfused_bytes,
        fused_global_memory_bytes: fused_bytes,
        global_memory_bytes_saved: unfused_bytes - fused_bytes,
        intermediate_materialization_bytes: materialized_bytes,
        launches_before,
        launches_after,
        launches_saved: launches_before - launches_after,
        estimated_peak_live_values_per_thread: peak_live,
        register_pressure_risk: match peak_live {
            0..=8 => RegisterPressureRisk::Low,
            9..=16 => RegisterPressureRisk::Moderate,
            _ => RegisterPressureRisk::High,
        },
    })
}

fn operator_traffic(operator: &Operator, index: &ProgramIndex<'_>) -> Result<u64, String> {
    let output = index.values[operator.output.as_str()];
    let output_elements = inferred_output_shape(operator, index)?
        .element_count()
        .ok_or("operator output element count overflows u64")?;
    let output_bytes = output_elements
        .checked_mul(u64::from(output.element_bytes))
        .ok_or("operator output byte count overflows u64")?;
    let mut input_bytes = 0u64;
    for input in &operator.inputs {
        if input.access == AccessMode::Write {
            continue;
        }
        let value = index.values[input.value.as_str()];
        let elements = match &operator.kind {
            OperatorKind::Pointwise => output_elements,
            OperatorKind::Reduction { .. } | OperatorKind::Copy => value
                .shape
                .element_count()
                .ok_or("operator input element count overflows u64")?,
        };
        input_bytes = input_bytes
            .checked_add(
                elements
                    .checked_mul(u64::from(value.element_bytes))
                    .ok_or("operator input byte count overflows u64")?,
            )
            .ok_or("operator input traffic overflows u64")?;
    }
    input_bytes
        .checked_add(output_bytes)
        .ok_or_else(|| "operator traffic overflows u64".into())
}

fn estimate_peak_live_values(group: &[&Operator], index: &ProgramIndex<'_>) -> Result<u64, String> {
    let mut peak = 0u64;
    for operator in group {
        let mut live = BTreeSet::new();
        for input in &operator.inputs {
            live.insert(input.value.as_str());
        }
        live.insert(operator.output.as_str());

        let values = live.into_iter().try_fold(0u64, |total, value_id| {
            let value = index.values[value_id];
            let elements = value
                .shape
                .element_count()
                .ok_or("live value element count overflows u64")?;
            let per_thread = elements
                .div_ceil(THREADS_PER_TILE)
                .clamp(1, MAX_VALUES_PER_THREAD);
            total
                .checked_add(per_thread)
                .ok_or("live-value estimate overflows u64")
        })?;
        peak = peak.max(values);
    }
    Ok(peak)
}
