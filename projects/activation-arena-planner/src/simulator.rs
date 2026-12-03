use crate::arena::{Allocation, ArenaPlan};
use crate::graph::{Graph, Lifetime, Schedule};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::{self, Display, Formatter};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SimulationReport {
    pub operations_simulated: usize,
    pub poison_events: usize,
    pub poisoned_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SimulationError {
    InvalidSchedule,
    MissingAllocation(usize),
    DuplicateAllocation(usize),
    InvalidAllocation(usize),
    OverlappingLiveAllocations { first: usize, second: usize },
    InvalidTensorMapping(usize),
    TensorOutsideAllocation(usize),
    TensorNotLive { tensor: usize, op: usize },
    PoisonedTensorRead { tensor: usize, op: usize },
    PoisonedTensorWrite { tensor: usize, op: usize },
    ArithmeticOverflow,
}

impl Display for SimulationError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchedule => formatter.write_str("schedule is inconsistent with the graph"),
            Self::MissingAllocation(group) => {
                write!(formatter, "alias group {group} has no arena allocation")
            }
            Self::DuplicateAllocation(group) => {
                write!(
                    formatter,
                    "alias group {group} has more than one allocation"
                )
            }
            Self::InvalidAllocation(group) => {
                write!(
                    formatter,
                    "alias group {group} has an invalid arena allocation"
                )
            }
            Self::OverlappingLiveAllocations { first, second } => write!(
                formatter,
                "live alias groups {first} and {second} overlap in arena memory"
            ),
            Self::InvalidTensorMapping(tensor) => {
                write!(
                    formatter,
                    "tensor {tensor} has an invalid alias-group mapping"
                )
            }
            Self::TensorOutsideAllocation(tensor) => {
                write!(
                    formatter,
                    "tensor {tensor} does not fit its alias-group allocation"
                )
            }
            Self::TensorNotLive { tensor, op } => {
                write!(
                    formatter,
                    "operation {op} accesses tensor {tensor} outside its lifetime"
                )
            }
            Self::PoisonedTensorRead { tensor, op } => write!(
                formatter,
                "operation {op} reads tensor {tensor} from a poisoned arena region"
            ),
            Self::PoisonedTensorWrite { tensor, op } => write!(
                formatter,
                "operation {op} writes tensor {tensor} in a poisoned arena region"
            ),
            Self::ArithmeticOverflow => {
                formatter.write_str("simulator address arithmetic overflowed")
            }
        }
    }
}

impl Error for SimulationError {}

#[derive(Clone, Copy, Debug)]
struct TensorRange {
    start: u64,
    end: u64,
    lifetime: Lifetime,
    group_index: usize,
}

/// Runs the scheduled graph against an abstract arena and poisons each released region.
/// The interval representation avoids allocating a backing vector for large tensors.
pub fn simulate(
    graph: &Graph,
    schedule: &Schedule,
    plan: &ArenaPlan,
) -> Result<SimulationReport, SimulationError> {
    graph
        .validate()
        .map_err(|_| SimulationError::InvalidSchedule)?;
    if schedule.order.len() != graph.operations.len()
        || schedule.tensor_lifetimes.len() != graph.tensors.len()
        || schedule.tensor_groups.len() != graph.tensors.len()
    {
        return Err(SimulationError::InvalidSchedule);
    }

    let mut seen_operations = vec![false; graph.operations.len()];
    for &operation in &schedule.order {
        let Some(seen) = seen_operations.get_mut(operation) else {
            return Err(SimulationError::InvalidSchedule);
        };
        if *seen {
            return Err(SimulationError::InvalidSchedule);
        }
        *seen = true;
    }

    let mut allocations = BTreeMap::<usize, Allocation>::new();
    for &allocation in &plan.allocations {
        if allocations.insert(allocation.id, allocation).is_some() {
            return Err(SimulationError::DuplicateAllocation(allocation.id));
        }
        let end = allocation
            .offset
            .checked_add(allocation.size)
            .ok_or(SimulationError::ArithmeticOverflow)?;
        if allocation.lifetime.start > allocation.lifetime.end || end > plan.arena_bytes {
            return Err(SimulationError::InvalidAllocation(allocation.id));
        }
    }

    let mut group_allocations = Vec::with_capacity(schedule.alias_groups.len());
    for group in &schedule.alias_groups {
        let allocation = allocations
            .get(&group.id)
            .copied()
            .ok_or(SimulationError::MissingAllocation(group.id))?;
        if group.alignment == 0
            || allocation.size != group.size
            || allocation.lifetime != group.lifetime
            || allocation.offset % group.alignment != 0
        {
            return Err(SimulationError::InvalidAllocation(group.id));
        }
        group_allocations.push(allocation);
    }
    if allocations.len() != group_allocations.len() {
        return Err(SimulationError::InvalidSchedule);
    }

    validate_no_live_overlap(schedule, &group_allocations)?;

    let mut tensor_ranges = Vec::with_capacity(graph.tensors.len());
    for (tensor_id, tensor) in graph.tensors.iter().enumerate() {
        let group_index = *schedule
            .tensor_groups
            .get(tensor_id)
            .ok_or(SimulationError::InvalidTensorMapping(tensor_id))?;
        let group = schedule
            .alias_groups
            .get(group_index)
            .ok_or(SimulationError::InvalidTensorMapping(tensor_id))?;
        if !group.members.contains(&tensor_id) {
            return Err(SimulationError::InvalidTensorMapping(tensor_id));
        }
        let allocation = group_allocations[group_index];
        let relative_offset = tensor.alias.map_or(0, |alias| alias.offset);
        let start = allocation
            .offset
            .checked_add(relative_offset)
            .ok_or(SimulationError::ArithmeticOverflow)?;
        let end = start
            .checked_add(tensor.bytes)
            .ok_or(SimulationError::ArithmeticOverflow)?;
        let allocation_end = allocation
            .offset
            .checked_add(allocation.size)
            .ok_or(SimulationError::ArithmeticOverflow)?;
        if end > allocation_end || start % tensor.alignment != 0 {
            return Err(SimulationError::TensorOutsideAllocation(tensor_id));
        }
        tensor_ranges.push(TensorRange {
            start,
            end,
            lifetime: schedule.tensor_lifetimes[tensor_id],
            group_index,
        });
    }

    let final_time = graph.operations.len();
    let mut active = vec![false; schedule.alias_groups.len()];
    let mut poisoned = Vec::<(u64, u64)>::new();
    let mut report = SimulationReport {
        operations_simulated: 0,
        poison_events: 0,
        poisoned_bytes: 0,
    };

    for time in 0..=final_time {
        for (group_index, group) in schedule.alias_groups.iter().enumerate() {
            if active[group_index] && group.lifetime.end < time {
                release_group(
                    group_index,
                    group_allocations[group_index],
                    &mut active,
                    &mut poisoned,
                    &mut report,
                )?;
            }
        }

        for (group_index, group) in schedule.alias_groups.iter().enumerate() {
            if group.lifetime.start == time {
                if active[group_index] {
                    return Err(SimulationError::InvalidSchedule);
                }
                active[group_index] = true;
                let allocation = group_allocations[group_index];
                clear_poisoned(
                    &mut poisoned,
                    allocation.offset,
                    allocation
                        .offset
                        .checked_add(allocation.size)
                        .ok_or(SimulationError::ArithmeticOverflow)?,
                );
            }
        }

        if time == final_time {
            for group_index in 0..schedule.alias_groups.len() {
                if active[group_index] {
                    release_group(
                        group_index,
                        group_allocations[group_index],
                        &mut active,
                        &mut poisoned,
                        &mut report,
                    )?;
                }
            }
            break;
        }

        let operation_id = schedule.order[time];
        let operation = graph
            .operations
            .get(operation_id)
            .ok_or(SimulationError::InvalidSchedule)?;
        for &tensor_id in &operation.inputs {
            check_access(
                tensor_id,
                operation_id,
                time,
                &tensor_ranges,
                &active,
                &poisoned,
                true,
            )?;
        }
        for &tensor_id in &operation.outputs {
            check_access(
                tensor_id,
                operation_id,
                time,
                &tensor_ranges,
                &active,
                &poisoned,
                false,
            )?;
        }
        report.operations_simulated += 1;

        for (group_index, group) in schedule.alias_groups.iter().enumerate() {
            if active[group_index] && group.lifetime.end == time {
                release_group(
                    group_index,
                    group_allocations[group_index],
                    &mut active,
                    &mut poisoned,
                    &mut report,
                )?;
            }
        }
    }

    Ok(report)
}

fn validate_no_live_overlap(
    schedule: &Schedule,
    allocations: &[Allocation],
) -> Result<(), SimulationError> {
    for left_index in 0..allocations.len() {
        let left = allocations[left_index];
        let left_end = left
            .offset
            .checked_add(left.size)
            .ok_or(SimulationError::ArithmeticOverflow)?;
        for right_index in left_index + 1..allocations.len() {
            let right = allocations[right_index];
            let right_end = right
                .offset
                .checked_add(right.size)
                .ok_or(SimulationError::ArithmeticOverflow)?;
            let live_together = left.lifetime.start <= right.lifetime.end
                && right.lifetime.start <= left.lifetime.end;
            let memory_overlaps = left.size > 0
                && right.size > 0
                && left.offset < right_end
                && right.offset < left_end;
            if live_together && memory_overlaps {
                return Err(SimulationError::OverlappingLiveAllocations {
                    first: schedule.alias_groups[left_index].id,
                    second: schedule.alias_groups[right_index].id,
                });
            }
        }
    }
    Ok(())
}

fn check_access(
    tensor_id: usize,
    operation_id: usize,
    time: usize,
    tensor_ranges: &[TensorRange],
    active: &[bool],
    poisoned: &[(u64, u64)],
    is_read: bool,
) -> Result<(), SimulationError> {
    let range = *tensor_ranges
        .get(tensor_id)
        .ok_or(SimulationError::InvalidTensorMapping(tensor_id))?;
    if is_poisoned(poisoned, range.start, range.end) {
        if is_read {
            return Err(SimulationError::PoisonedTensorRead {
                tensor: tensor_id,
                op: operation_id,
            });
        }
        return Err(SimulationError::PoisonedTensorWrite {
            tensor: tensor_id,
            op: operation_id,
        });
    }
    if time < range.lifetime.start || time > range.lifetime.end || !active[range.group_index] {
        return Err(SimulationError::TensorNotLive {
            tensor: tensor_id,
            op: operation_id,
        });
    }
    Ok(())
}

fn release_group(
    group_index: usize,
    allocation: Allocation,
    active: &mut [bool],
    poisoned: &mut Vec<(u64, u64)>,
    report: &mut SimulationReport,
) -> Result<(), SimulationError> {
    if !active[group_index] {
        return Err(SimulationError::InvalidSchedule);
    }
    active[group_index] = false;
    if allocation.size == 0 {
        return Ok(());
    }
    let end = allocation
        .offset
        .checked_add(allocation.size)
        .ok_or(SimulationError::ArithmeticOverflow)?;
    report.poisoned_bytes = report
        .poisoned_bytes
        .checked_add(allocation.size)
        .ok_or(SimulationError::ArithmeticOverflow)?;
    report.poison_events += 1;
    add_poisoned(poisoned, allocation.offset, end)?;
    Ok(())
}

fn is_poisoned(poisoned: &[(u64, u64)], start: u64, end: u64) -> bool {
    start < end
        && poisoned
            .iter()
            .any(|&(poison_start, poison_end)| start < poison_end && poison_start < end)
}

fn add_poisoned(
    poisoned: &mut Vec<(u64, u64)>,
    start: u64,
    end: u64,
) -> Result<(), SimulationError> {
    if start >= end {
        return Ok(());
    }
    let mut ranges = poisoned.clone();
    ranges.push((start, end));
    ranges.sort_unstable_by_key(|range| range.0);
    poisoned.clear();
    for (range_start, range_end) in ranges {
        if let Some(last) = poisoned.last_mut() {
            if range_start <= last.1 {
                last.1 = last.1.max(range_end);
                continue;
            }
        }
        poisoned.push((range_start, range_end));
    }
    Ok(())
}

fn clear_poisoned(poisoned: &mut Vec<(u64, u64)>, start: u64, end: u64) {
    if start >= end {
        return;
    }
    let mut remaining = Vec::with_capacity(poisoned.len() + 1);
    for (poison_start, poison_end) in poisoned.drain(..) {
        if poison_end <= start || end <= poison_start {
            remaining.push((poison_start, poison_end));
            continue;
        }
        if poison_start < start {
            remaining.push((poison_start, start));
        }
        if end < poison_end {
            remaining.push((end, poison_end));
        }
    }
    *poisoned = remaining;
}

#[cfg(test)]
mod tests {
    use super::{simulate, SimulationError};
    use crate::arena::{plan_best_fit, plan_no_reuse, PlacementRequest};
    use crate::graph::{Graph, Operation, TensorSpec, ViewAlias};

    #[test]
    fn simulator_preserves_alias_offsets_and_poisons_released_regions() {
        let mut base = TensorSpec::new("base", 32, 8);
        base.alias = Some(ViewAlias {
            group: 4,
            offset: 0,
        });
        let mut view = TensorSpec::new("view", 16, 8);
        view.alias = Some(ViewAlias {
            group: 4,
            offset: 8,
        });
        let mut output = TensorSpec::new("output", 24, 8);
        output.retained = true;
        let graph = Graph::new(
            vec![base, view, output],
            vec![
                Operation::new("produce", vec![], vec![0, 1]),
                Operation::new("consume", vec![0, 1], vec![2]),
            ],
        )
        .unwrap();
        let schedule = graph.schedule().unwrap();
        let requests = schedule
            .alias_groups
            .iter()
            .map(|group| PlacementRequest {
                id: group.id,
                size: group.size,
                alignment: group.alignment,
                lifetime: group.lifetime,
            })
            .collect::<Vec<_>>();
        let plan = plan_best_fit(&requests).unwrap();
        let report = simulate(&graph, &schedule, &plan).unwrap();
        assert_eq!(report.operations_simulated, 2);
        assert!(report.poison_events >= 1);
        assert!(report.poisoned_bytes >= 24);

        let first = plan.allocations.iter().find(|item| item.id == 0).unwrap();
        assert_eq!(first.offset, 0);
    }

    #[test]
    fn simulator_reports_reads_from_a_released_region() {
        let graph = Graph::new(
            vec![
                TensorSpec::new("input", 8, 8),
                TensorSpec::new("middle", 8, 8),
                TensorSpec::new("output", 8, 8),
            ],
            vec![
                Operation::new("produce_middle", vec![0], vec![1]),
                Operation::new("consume_middle", vec![1], vec![2]),
            ],
        )
        .unwrap();
        let mut schedule = graph.schedule().unwrap();
        let mut requests = schedule
            .alias_groups
            .iter()
            .map(|group| PlacementRequest {
                id: group.id,
                size: group.size,
                alignment: group.alignment,
                lifetime: group.lifetime,
            })
            .collect::<Vec<_>>();
        let middle_group = schedule.tensor_groups[1];
        schedule.alias_groups[middle_group].lifetime.end = 0;
        for request in &mut requests {
            if request.id == middle_group {
                request.lifetime.end = 0;
            }
        }
        let plan = plan_no_reuse(&requests).unwrap();
        assert!(matches!(
            simulate(&graph, &schedule, &plan),
            Err(SimulationError::PoisonedTensorRead { tensor: 1, op: 1 })
        ));
    }
}
