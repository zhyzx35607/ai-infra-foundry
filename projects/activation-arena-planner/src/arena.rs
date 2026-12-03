use crate::graph::Lifetime;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::{self, Display, Formatter};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacementRequest {
    pub id: usize,
    pub size: u64,
    pub alignment: u64,
    pub lifetime: Lifetime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allocation {
    pub id: usize,
    pub offset: u64,
    pub size: u64,
    pub lifetime: Lifetime,
}

impl Allocation {
    pub fn view_offset(&self, relative_offset: u64) -> Result<u64, PlanError> {
        self.offset
            .checked_add(relative_offset)
            .ok_or(PlanError::ArithmeticOverflow)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FragmentationStats {
    pub total_requested_bytes: u64,
    pub peak_live_bytes: u64,
    pub fragmentation_bytes: u64,
    pub baseline_bytes: u64,
    pub saved_bytes: u64,
    pub final_free_bytes: u64,
    pub largest_final_free_block: u64,
    pub final_free_block_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArenaPlan {
    pub allocations: Vec<Allocation>,
    pub arena_bytes: u64,
    pub stats: FragmentationStats,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    InvalidAlignment { id: usize, alignment: u64 },
    InvalidLifetime { id: usize, start: usize, end: usize },
    DuplicateId(usize),
    ArithmeticOverflow,
}

impl Display for PlanError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAlignment { id, alignment } => write!(
                formatter,
                "placement {id} has invalid alignment {alignment}, expected a nonzero power of two"
            ),
            Self::InvalidLifetime { id, start, end } => {
                write!(
                    formatter,
                    "placement {id} has reversed lifetime {start}..={end}"
                )
            }
            Self::DuplicateId(id) => write!(formatter, "duplicate placement id {id}"),
            Self::ArithmeticOverflow => formatter.write_str("arena size arithmetic overflowed"),
        }
    }
}

impl Error for PlanError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FreeBlock {
    offset: u64,
    size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveBlock {
    end: usize,
    offset: u64,
    size: u64,
}

pub fn plan_best_fit(requests: &[PlacementRequest]) -> Result<ArenaPlan, PlanError> {
    validate_requests(requests)?;
    let ordered = ordered_requests(requests);
    let mut allocations = Vec::with_capacity(requests.len());
    let mut active: Vec<ActiveBlock> = Vec::new();
    let mut free = Vec::new();
    let mut high_water = 0_u64;

    for request in ordered {
        let mut still_active = Vec::with_capacity(active.len());
        for block in active.drain(..) {
            if block.end < request.lifetime.start {
                if block.size != 0 {
                    free.push(FreeBlock {
                        offset: block.offset,
                        size: block.size,
                    });
                }
            } else {
                still_active.push(block);
            }
        }
        active = still_active;
        coalesce(&mut free)?;

        let offset = if request.size == 0 {
            align_up(0, request.alignment)?
        } else if let Some(index) = best_fit_index(&free, request)? {
            let block = free.remove(index);
            let aligned_offset = align_up(block.offset, request.alignment)?;
            let prefix_size = aligned_offset - block.offset;
            let used_end = aligned_offset
                .checked_add(request.size)
                .ok_or(PlanError::ArithmeticOverflow)?;
            let block_end = block
                .offset
                .checked_add(block.size)
                .ok_or(PlanError::ArithmeticOverflow)?;
            if prefix_size > 0 {
                free.push(FreeBlock {
                    offset: block.offset,
                    size: prefix_size,
                });
            }
            if used_end < block_end {
                free.push(FreeBlock {
                    offset: used_end,
                    size: block_end - used_end,
                });
            }
            coalesce(&mut free)?;
            aligned_offset
        } else {
            let offset = align_up(high_water, request.alignment)?;
            if offset > high_water {
                free.push(FreeBlock {
                    offset: high_water,
                    size: offset - high_water,
                });
                coalesce(&mut free)?;
            }
            high_water = offset
                .checked_add(request.size)
                .ok_or(PlanError::ArithmeticOverflow)?;
            offset
        };

        if request.size > 0 {
            active.push(ActiveBlock {
                end: request.lifetime.end,
                offset,
                size: request.size,
            });
        }
        allocations.push(Allocation {
            id: request.id,
            offset,
            size: request.size,
            lifetime: request.lifetime,
        });
    }

    let arena_bytes = high_water;
    finish_plan(requests, allocations, arena_bytes, &free, false)
}

pub fn plan_no_reuse(requests: &[PlacementRequest]) -> Result<ArenaPlan, PlanError> {
    validate_requests(requests)?;
    let mut high_water = 0_u64;
    let mut allocations = Vec::with_capacity(requests.len());

    for request in ordered_requests(requests) {
        let offset = if request.size == 0 {
            0
        } else {
            align_up(high_water, request.alignment)?
        };
        if request.size > 0 {
            high_water = offset
                .checked_add(request.size)
                .ok_or(PlanError::ArithmeticOverflow)?;
        }
        allocations.push(Allocation {
            id: request.id,
            offset,
            size: request.size,
            lifetime: request.lifetime,
        });
    }

    finish_plan(requests, allocations, high_water, &[], true)
}

fn validate_requests(requests: &[PlacementRequest]) -> Result<(), PlanError> {
    let mut ids = requests
        .iter()
        .map(|request| request.id)
        .collect::<Vec<_>>();
    ids.sort_unstable();
    if let Some(duplicate) = ids.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(PlanError::DuplicateId(duplicate[0]));
    }
    for request in requests {
        if request.alignment == 0 || !request.alignment.is_power_of_two() {
            return Err(PlanError::InvalidAlignment {
                id: request.id,
                alignment: request.alignment,
            });
        }
        if request.lifetime.start > request.lifetime.end {
            return Err(PlanError::InvalidLifetime {
                id: request.id,
                start: request.lifetime.start,
                end: request.lifetime.end,
            });
        }
    }
    Ok(())
}

fn ordered_requests(requests: &[PlacementRequest]) -> Vec<PlacementRequest> {
    let mut ordered = requests.to_vec();
    ordered.sort_by_key(|request| (request.lifetime.start, request.id));
    ordered
}

fn align_up(value: u64, alignment: u64) -> Result<u64, PlanError> {
    let mask = alignment - 1;
    let remainder = value & mask;
    if remainder == 0 {
        return Ok(value);
    }
    value
        .checked_add(alignment - remainder)
        .ok_or(PlanError::ArithmeticOverflow)
}

fn best_fit_index(
    free: &[FreeBlock],
    request: PlacementRequest,
) -> Result<Option<usize>, PlanError> {
    let mut best: Option<(usize, u64, u64)> = None;
    for (index, block) in free.iter().enumerate() {
        let Ok(aligned_offset) = align_up(block.offset, request.alignment) else {
            continue;
        };
        let prefix_size = aligned_offset - block.offset;
        let needed = prefix_size
            .checked_add(request.size)
            .ok_or(PlanError::ArithmeticOverflow)?;
        if needed > block.size {
            continue;
        }
        let leftover = block.size - needed;
        let candidate = (index, leftover, aligned_offset);
        if best.is_none_or(|current| (leftover, aligned_offset) < (current.1, current.2)) {
            best = Some(candidate);
        }
    }
    Ok(best.map(|candidate| candidate.0))
}

fn coalesce(blocks: &mut Vec<FreeBlock>) -> Result<(), PlanError> {
    blocks.retain(|block| block.size > 0);
    blocks.sort_by_key(|block| block.offset);
    let mut merged: Vec<FreeBlock> = Vec::with_capacity(blocks.len());
    for block in blocks.drain(..) {
        if let Some(previous) = merged.last_mut() {
            let previous_end = previous
                .offset
                .checked_add(previous.size)
                .ok_or(PlanError::ArithmeticOverflow)?;
            if block.offset < previous_end {
                return Err(PlanError::ArithmeticOverflow);
            }
            if block.offset == previous_end {
                previous.size = previous
                    .size
                    .checked_add(block.size)
                    .ok_or(PlanError::ArithmeticOverflow)?;
                continue;
            }
        }
        merged.push(block);
    }
    *blocks = merged;
    Ok(())
}

fn finish_plan(
    requests: &[PlacementRequest],
    allocations: Vec<Allocation>,
    arena_bytes: u64,
    free: &[FreeBlock],
    no_reuse: bool,
) -> Result<ArenaPlan, PlanError> {
    let total_requested_bytes = requests.iter().try_fold(0_u64, |total, request| {
        total
            .checked_add(request.size)
            .ok_or(PlanError::ArithmeticOverflow)
    })?;
    let peak_live_bytes = peak_live_bytes(requests)?;
    let fragmentation_bytes = arena_bytes
        .checked_sub(peak_live_bytes)
        .ok_or(PlanError::ArithmeticOverflow)?;
    let mut final_free_bytes = 0_u64;
    let mut largest_final_free_block = 0_u64;
    for block in free {
        final_free_bytes = final_free_bytes
            .checked_add(block.size)
            .ok_or(PlanError::ArithmeticOverflow)?;
        largest_final_free_block = largest_final_free_block.max(block.size);
    }
    let baseline_bytes = if no_reuse {
        arena_bytes
    } else {
        baseline_bytes(requests)?
    };
    let saved_bytes = baseline_bytes.saturating_sub(arena_bytes);
    Ok(ArenaPlan {
        allocations,
        arena_bytes,
        stats: FragmentationStats {
            total_requested_bytes,
            peak_live_bytes,
            fragmentation_bytes,
            baseline_bytes,
            saved_bytes,
            final_free_bytes,
            largest_final_free_block,
            final_free_block_count: free.len(),
        },
    })
}

fn baseline_bytes(requests: &[PlacementRequest]) -> Result<u64, PlanError> {
    let mut high_water = 0_u64;
    for request in ordered_requests(requests) {
        if request.size > 0 {
            high_water = align_up(high_water, request.alignment)?
                .checked_add(request.size)
                .ok_or(PlanError::ArithmeticOverflow)?;
        }
    }
    Ok(high_water)
}

fn peak_live_bytes(requests: &[PlacementRequest]) -> Result<u64, PlanError> {
    let mut events: BTreeMap<usize, (u64, u64)> = BTreeMap::new();
    for request in requests {
        let start = events.entry(request.lifetime.start).or_default();
        start.0 = start
            .0
            .checked_add(request.size)
            .ok_or(PlanError::ArithmeticOverflow)?;
        let end = events.entry(request.lifetime.end).or_default();
        end.1 = end
            .1
            .checked_add(request.size)
            .ok_or(PlanError::ArithmeticOverflow)?;
    }
    let mut live = 0_u64;
    let mut peak = 0_u64;
    for (_, (starting, ending)) in events {
        live = live
            .checked_add(starting)
            .ok_or(PlanError::ArithmeticOverflow)?;
        peak = peak.max(live);
        live = live
            .checked_sub(ending)
            .ok_or(PlanError::ArithmeticOverflow)?;
    }
    Ok(peak)
}

#[cfg(test)]
mod tests {
    use super::{plan_best_fit, plan_no_reuse, PlacementRequest};
    use crate::graph::Lifetime;

    fn request(id: usize, size: u64, alignment: u64, start: usize, end: usize) -> PlacementRequest {
        PlacementRequest {
            id,
            size,
            alignment,
            lifetime: Lifetime { start, end },
        }
    }

    #[test]
    fn splits_free_blocks_and_coalesces_them_for_later_placement() {
        let requests = [
            request(0, 128, 1, 0, 0),
            request(1, 128, 1, 0, 5),
            request(2, 32, 1, 1, 2),
            request(3, 64, 1, 2, 3),
            request(4, 32, 1, 4, 4),
            request(5, 128, 1, 6, 6),
        ];
        let plan = plan_best_fit(&requests).expect("valid requests should be planned");
        let offsets = plan
            .allocations
            .iter()
            .map(|allocation| (allocation.id, allocation.offset))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(offsets[&2], 0);
        assert_eq!(offsets[&3], 32);
        assert_eq!(offsets[&5], 0);
        assert_eq!(plan.arena_bytes, 256);
    }

    #[test]
    fn aligns_placements_and_reuses_only_nonoverlapping_lifetimes() {
        let requests = [
            request(0, 17, 16, 0, 1),
            request(1, 24, 8, 0, 2),
            request(2, 8, 32, 2, 3),
        ];
        let plan = plan_best_fit(&requests).expect("valid requests should be planned");
        for allocation in &plan.allocations {
            let alignment = requests
                .iter()
                .find(|request| request.id == allocation.id)
                .expect("request exists")
                .alignment;
            assert_eq!(allocation.offset % alignment, 0);
        }
        for (index, left) in plan.allocations.iter().enumerate() {
            for right in &plan.allocations[index + 1..] {
                let lifetimes_overlap = left.lifetime.start <= right.lifetime.end
                    && right.lifetime.start <= left.lifetime.end;
                let memory_overlaps = left.offset < right.offset + right.size
                    && right.offset < left.offset + left.size;
                assert!(!(lifetimes_overlap && memory_overlaps));
            }
        }
    }

    #[test]
    fn no_reuse_baseline_gives_each_request_a_distinct_region() {
        let requests = [request(0, 10, 1, 0, 2), request(1, 12, 8, 1, 1)];
        let plan = plan_no_reuse(&requests).expect("valid requests should be planned");
        assert_eq!(plan.arena_bytes, 28);
        assert_eq!(plan.stats.baseline_bytes, 28);
        assert_eq!(plan.allocations[0].offset, 0);
        assert_eq!(plan.allocations[1].offset, 16);
    }

    #[test]
    fn rejects_size_overflow_and_checks_view_offset_addition() {
        let max = request(0, u64::MAX, 1, 0, 0);
        let plan = plan_best_fit(&[max]).expect("maximum representable arena is valid");
        assert_eq!(plan.arena_bytes, u64::MAX);
        let allocation = super::Allocation {
            id: 0,
            offset: u64::MAX,
            size: 0,
            lifetime: Lifetime { start: 0, end: 0 },
        };
        assert!(allocation.view_offset(1).is_err());

        let overflow = [request(0, u64::MAX, 1, 0, 0), request(1, 1, 1, 0, 0)];
        assert!(plan_best_fit(&overflow).is_err());
    }
}
