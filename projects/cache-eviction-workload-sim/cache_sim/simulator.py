"""Replay bounded traces against byte-capacity cache policies."""

import heapq
from collections import defaultdict
from dataclasses import asdict, dataclass
from typing import Any

from .model import TraceEvent, validate_trace
from .policies import Entry, Policy, SegmentedLRU, create_policy


@dataclass(slots=True)
class Counters:
    requests: int = 0
    hits: int = 0
    bytes_requested: int = 0
    bytes_hit: int = 0
    evictions: int = 0
    bytes_evicted: int = 0
    expirations: int = 0
    bytes_expired: int = 0
    admissions: int = 0
    admission_bypasses: int = 0
    occupancy_sum: int = 0
    peak_occupancy_bytes: int = 0

    def result(self, capacity_bytes: int) -> dict[str, Any]:
        return {
            **asdict(self),
            "request_hit_rate": self.hits / self.requests if self.requests else 0.0,
            "byte_hit_rate": self.bytes_hit / self.bytes_requested if self.bytes_requested else 0.0,
            "average_occupancy_bytes": self.occupancy_sum / self.requests if self.requests else 0.0,
            "evictions_per_request": self.evictions / self.requests if self.requests else 0.0,
            "capacity_bytes": capacity_bytes,
        }


def simulate(
    events: list[TraceEvent],
    *,
    capacity_bytes: int,
    policy_name: str,
    protected_ratio: float = 0.8,
    max_events: int = 1_000_000,
) -> dict[str, Any]:
    if type(capacity_bytes) is not int or capacity_bytes <= 0:
        raise ValueError("capacity_bytes must be a positive integer")
    validate_trace(events, max_events=max_events)
    policy: Policy = (
        SegmentedLRU(protected_ratio) if policy_name == "slru" else create_policy(policy_name)
    )
    totals = Counters()
    phases: dict[str, Counters] = defaultdict(Counters)
    occupancy = 0
    expiration_heap: list[tuple[int, int, str]] = []
    for event in events:
        counters = phases[event.phase]
        occupancy -= _expire(policy, expiration_heap, event.timestamp, totals, counters)
        totals.requests += 1
        counters.requests += 1
        totals.bytes_requested += event.size_bytes
        counters.bytes_requested += event.size_bytes

        old = policy.entries.get(event.key)
        if old is not None:
            policy.access(event)
            totals.hits += 1
            counters.hits += 1
            totals.bytes_hit += event.size_bytes
            counters.bytes_hit += event.size_bytes
        elif event.size_bytes > capacity_bytes or (
            event.expires_at is not None and event.expires_at <= event.timestamp
        ):
            totals.admission_bypasses += 1
            counters.admission_bypasses += 1
        else:
            # A changed object size is a miss and replaces the prior version.
            while occupancy + event.size_bytes > capacity_bytes:
                _, removed = policy.evict_one()
                size = removed.size_bytes
                occupancy -= size
                totals.evictions += 1
                counters.evictions += 1
                totals.bytes_evicted += size
                counters.bytes_evicted += size
            policy.insert(event.key, Entry(event.size_bytes, event.expires_at))
            if event.expires_at is not None:
                heapq.heappush(
                    expiration_heap, (event.expires_at, event.request_id, event.key)
                )
            occupancy += event.size_bytes
            totals.admissions += 1
            counters.admissions += 1

        if isinstance(policy, SegmentedLRU):
            policy.rebalance(int(capacity_bytes * policy.protected_ratio))
        totals.occupancy_sum += occupancy
        counters.occupancy_sum += occupancy
        totals.peak_occupancy_bytes = max(totals.peak_occupancy_bytes, occupancy)
        counters.peak_occupancy_bytes = max(counters.peak_occupancy_bytes, occupancy)

        if occupancy < 0 or occupancy > capacity_bytes or occupancy != sum(
            entry.size_bytes for entry in policy.entries.values()
        ):
            raise RuntimeError("cache occupancy invariant violated")

    return {
        "policy": policy_name,
        "capacity_bytes": capacity_bytes,
        "occupancy_bytes": occupancy,
        "metrics": totals.result(capacity_bytes),
        "phases": {
            name: counters.result(capacity_bytes)
            for name, counters in sorted(phases.items())
        },
    }


def _expire(
    policy: Policy,
    expiration_heap: list[tuple[int, int, str]],
    timestamp: int,
    totals: Counters,
    counters: Counters,
) -> int:
    expired_bytes = 0
    while expiration_heap and expiration_heap[0][0] <= timestamp:
        expires_at, _, key = heapq.heappop(expiration_heap)
        entry = policy.entries.get(key)
        if entry is None or entry.expires_at != expires_at:
            continue
        size = entry.size_bytes
        policy.remove(key)
        expired_bytes += size
        totals.expirations += 1
        counters.expirations += 1
        totals.bytes_expired += size
        counters.bytes_expired += size
    return expired_bytes
