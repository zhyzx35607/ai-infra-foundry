"""Parameter-aware interval intersections for optimizer-state resharding."""

from __future__ import annotations

from dataclasses import dataclass

from .schema import DTYPE_BYTES, Interval, Manifest, RankShard, validate_manifest


@dataclass(frozen=True)
class PlannedShard:
    rank: int
    first_file: str
    second_file: str
    intervals: tuple[Interval, ...]


@dataclass(frozen=True)
class Transfer:
    parameter_id: str
    start: int
    end: int
    source_rank: int
    source_first_file: str
    source_second_file: str
    source_first_offset: int
    source_second_offset: int
    target_rank: int
    target_first_offset: int
    target_second_offset: int

    @property
    def elements(self) -> int:
        return self.end - self.start


@dataclass(frozen=True)
class ReshardPlan:
    target_world_size: int
    shards: tuple[PlannedShard, ...]
    transfers: tuple[Transfer, ...]


def _balanced_ranges(total: int, world_size: int) -> tuple[tuple[int, int], ...]:
    quotient, remainder = divmod(total, world_size)
    result: list[tuple[int, int]] = []
    cursor = 0
    for rank in range(world_size):
        length = quotient + (1 if rank < remainder else 0)
        result.append((cursor, cursor + length))
        cursor += length
    return tuple(result)


def plan_reshard(manifest: Manifest, target_world_size: int) -> ReshardPlan:
    """Plan a bounded-copy reshard from any source world to a target world.

    Parameters are laid out in stable parameter-id order. Both source and
    destination ranges are parameter-local, so boundaries can split a tensor
    without losing its identity or step metadata. Empty destination partitions
    are represented explicitly in ``shards``.
    """

    validate_manifest(manifest)
    if isinstance(target_world_size, bool) or not isinstance(target_world_size, int) or target_world_size < 1:
        raise ValueError("target_world_size must be a positive integer")

    parameters = tuple(sorted(manifest.parameters, key=lambda parameter: parameter.id))
    logical_starts: dict[str, int] = {}
    cursor = 0
    for parameter in parameters:
        logical_starts[parameter.id] = cursor
        cursor += parameter.element_count
    destination_ranges = _balanced_ranges(cursor, target_world_size)

    source_by_parameter: dict[str, list[tuple[int, int, RankShard, Interval]]] = {
        parameter.id: [] for parameter in parameters
    }
    for shard in manifest.shards:
        for interval in shard.intervals:
            source_by_parameter[interval.parameter_id].append((interval.start, interval.end, shard, interval))
    for ranges in source_by_parameter.values():
        ranges.sort(key=lambda item: (item[0], item[1]))

    planned_shards: list[PlannedShard] = []
    transfers: list[Transfer] = []
    for target_rank, (global_start, global_end) in enumerate(destination_ranges):
        target_intervals: list[Interval] = []
        first_cursor = 0
        second_cursor = 0
        for parameter in parameters:
            parameter_start = logical_starts[parameter.id]
            parameter_end = parameter_start + parameter.element_count
            intersection_start = max(global_start, parameter_start)
            intersection_end = min(global_end, parameter_end)
            if intersection_start >= intersection_end:
                continue
            local_start = intersection_start - parameter_start
            local_end = intersection_end - parameter_start
            byte_width = DTYPE_BYTES[parameter.dtype]
            first_cursor = ((first_cursor + byte_width - 1) // byte_width) * byte_width
            second_cursor = ((second_cursor + byte_width - 1) // byte_width) * byte_width
            target_first_base = first_cursor
            target_second_base = second_cursor
            element_bytes = (local_end - local_start) * byte_width
            target_intervals.append(
                Interval(
                    parameter_id=parameter.id,
                    start=local_start,
                    end=local_end,
                    first_offset=target_first_base,
                    second_offset=target_second_base,
                )
            )

            for source_start, source_end, source_shard_obj, source_interval in source_by_parameter[parameter.id]:
                overlap_start = max(local_start, source_start)
                overlap_end = min(local_end, source_end)
                if overlap_start >= overlap_end:
                    continue
                source_shard = source_shard_obj
                source_delta = overlap_start - source_start
                target_delta = overlap_start - local_start
                transfers.append(
                    Transfer(
                        parameter_id=parameter.id,
                        start=overlap_start,
                        end=overlap_end,
                        source_rank=source_shard.rank,
                        source_first_file=source_shard.first_file,
                        source_second_file=source_shard.second_file,
                        source_first_offset=source_interval.first_offset + source_delta * byte_width,
                        source_second_offset=source_interval.second_offset + source_delta * byte_width,
                        target_rank=target_rank,
                        target_first_offset=target_first_base + target_delta * byte_width,
                        target_second_offset=target_second_base + target_delta * byte_width,
                    )
                )
            first_cursor += element_bytes
            second_cursor += element_bytes

        planned_shards.append(
            PlannedShard(
                rank=target_rank,
                first_file=f"rank-{target_rank:05d}.first.bin",
                second_file=f"rank-{target_rank:05d}.second.bin",
                intervals=tuple(target_intervals),
            )
        )

    return ReshardPlan(target_world_size, tuple(planned_shards), tuple(transfers))
