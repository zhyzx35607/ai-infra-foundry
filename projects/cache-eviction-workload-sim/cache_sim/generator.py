"""Seeded, bounded trace generation for cache workload experiments."""

from __future__ import annotations

import math
import random
from bisect import bisect_left
from dataclasses import dataclass

from .model import TraceEvent

MAX_REQUESTS = 1_000_000
MAX_KEY_SPACE = 1_000_000
MAX_PHASES = 100


@dataclass(frozen=True)
class PhaseSpec:
    label: str
    requests: int
    distribution: str = "zipf"
    key_space: int = 100
    hot_keys: int = 10
    hot_fraction: float = 0.8
    zipf_exponent: float = 1.1


def generate_trace(
    seed: int,
    phases: list[PhaseSpec],
    *,
    tenants: tuple[str, ...] = ("tenant-0",),
    size_range: tuple[int, int] = (1, 4096),
    ttl_range: tuple[int, int] | None = (10, 100),
    expiry_rate: float = 0.25,
    timestamp_step: int = 1,
) -> list[TraceEvent]:
    """Generate reproducible events for uniform, Zipf, or scan-heavy phases.

    All bounds and ranges are validated before allocation. Scan phases devote
    ``hot_fraction`` of requests to a small hot set and stream through the
    remaining key space for scan requests.
    """
    if not 0 <= len(phases) <= MAX_PHASES:
        raise ValueError(f"phases must contain at most {MAX_PHASES} entries")
    total_requests = sum(phase.requests for phase in phases)
    if total_requests > MAX_REQUESTS:
        raise ValueError(f"total requests must not exceed {MAX_REQUESTS}")
    if not tenants or any(
        not isinstance(tenant, str) or not tenant or len(tenant) > 128 for tenant in tenants
    ):
        raise ValueError("tenants must contain labels of 1 to 128 characters")
    _validate_range("size_range", size_range, minimum=1)
    if ttl_range is not None:
        _validate_range("ttl_range", ttl_range, minimum=1)
    if not 0.0 <= expiry_rate <= 1.0:
        raise ValueError("expiry_rate must be between 0 and 1")
    if timestamp_step <= 0:
        raise ValueError("timestamp_step must be positive")

    rng = random.Random(seed)
    events: list[TraceEvent] = []
    object_values: dict[str, tuple[int, int | None]] = {}
    timestamp = 0
    for phase in phases:
        if not isinstance(phase.label, str) or not phase.label or len(phase.label) > 128:
            raise ValueError("phase labels must contain 1 to 128 characters")
        if phase.requests < 0 or phase.requests > MAX_REQUESTS:
            raise ValueError(f"phase requests must be between 0 and {MAX_REQUESTS}")
        if not 1 <= phase.key_space <= MAX_KEY_SPACE:
            raise ValueError(f"key_space must be between 1 and {MAX_KEY_SPACE}")
        if phase.distribution not in {"uniform", "zipf", "scan"}:
            raise ValueError("distribution must be uniform, zipf, or scan")
        if not 1 <= phase.hot_keys <= phase.key_space:
            raise ValueError("hot_keys must be between 1 and key_space")
        if not 0.0 <= phase.hot_fraction <= 1.0:
            raise ValueError("hot_fraction must be between 0 and 1")
        if not math.isfinite(phase.zipf_exponent) or phase.zipf_exponent <= 0:
            raise ValueError("zipf_exponent must be positive and finite")

        zipf_cumulative = _zipf_cumulative(phase.key_space, phase.zipf_exponent)
        scan_position = 0
        for _ in range(phase.requests):
            tenant = tenants[rng.randrange(len(tenants))]
            if phase.distribution == "uniform":
                object_id = rng.randrange(phase.key_space)
            elif phase.distribution == "zipf":
                object_id = bisect_left(zipf_cumulative, rng.random())
            elif (
                phase.hot_keys == phase.key_space
                or rng.random() < phase.hot_fraction
            ):
                object_id = rng.randrange(phase.hot_keys)
            else:
                object_id = phase.hot_keys + scan_position % (phase.key_space - phase.hot_keys)
                scan_position += 1

            timestamp += timestamp_step
            key = f"{tenant}:object-{object_id}"
            object_value = object_values.get(key)
            if object_value is None or (
                object_value[1] is not None and object_value[1] <= timestamp
            ):
                expires_at = None
                if ttl_range is not None and rng.random() < expiry_rate:
                    expires_at = timestamp + rng.randint(ttl_range[0], ttl_range[1])
                object_value = (rng.randint(size_range[0], size_range[1]), expires_at)
                object_values[key] = object_value
            events.append(
                TraceEvent(
                    request_id=len(events),
                    timestamp=timestamp,
                    key=key,
                    size_bytes=object_value[0],
                    expires_at=object_value[1],
                    tenant=tenant,
                    phase=phase.label,
                )
            )
    return events


def _validate_range(name: str, value: tuple[int, int], *, minimum: int) -> None:
    if len(value) != 2 or value[0] < minimum or value[1] < value[0]:
        raise ValueError(f"{name} must be an ordered pair with values >= {minimum}")


def _zipf_cumulative(key_space: int, exponent: float) -> list[float]:
    weights = [1.0 / (rank**exponent) for rank in range(1, key_space + 1)]
    total = sum(weights)
    cumulative: list[float] = []
    running = 0.0
    for weight in weights:
        running += weight / total
        cumulative.append(running)
    cumulative[-1] = 1.0
    return cumulative
