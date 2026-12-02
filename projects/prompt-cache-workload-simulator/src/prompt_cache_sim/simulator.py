"""Token-capacity cache simulator with tenant isolation and explicit TTL semantics."""

from __future__ import annotations

from collections import OrderedDict, defaultdict
from dataclasses import asdict, dataclass, field
from typing import Literal

from .model import Request, validate_trace

Eviction = Literal["lru", "ttl"]
Admission = Literal["always", "ttl", "priority"]


@dataclass(frozen=True, slots=True)
class Policy:
    name: str
    eviction: Eviction = "lru"
    admission: Admission = "always"
    ttl: float | None = None
    min_priority: int = 0

    def __post_init__(self) -> None:
        if self.eviction not in ("lru", "ttl") or self.admission not in (
            "always",
            "ttl",
            "priority",
        ):
            raise ValueError("unsupported eviction or admission policy")
        if self.ttl is not None and self.ttl <= 0:
            raise ValueError("ttl must be positive")
        if self.admission == "ttl" and self.ttl is None:
            raise ValueError("TTL admission requires ttl")
        if self.min_priority < 0:
            raise ValueError("min_priority must be non-negative")


@dataclass(slots=True)
class TenantMetrics:
    requests: int = 0
    hits: int = 0
    misses: int = 0
    requested_tokens: int = 0
    hit_tokens: int = 0
    saved_prefill_tokens: int = 0

    @property
    def hit_rate(self) -> float:
        return self.hits / self.requests if self.requests else 0.0


@dataclass(slots=True)
class SimulationResult:
    policy: str
    capacity_tokens: int
    requests: int
    hits: int
    misses: int
    hit_tokens: int
    requested_tokens: int
    saved_prefill_tokens: int
    evictions: int
    expirations: int
    admission_rejections: int
    peak_occupancy_tokens: int
    final_occupancy_tokens: int
    hit_rate: float
    token_hit_rate: float
    mean_latency_ms: float
    p95_latency_ms: float
    tenants: dict[str, TenantMetrics] = field(default_factory=dict)
    jain_fairness: float = 1.0

    def as_dict(self) -> dict[str, object]:
        result = asdict(self)
        result["tenants"] = {
            name: {**asdict(metrics), "hit_rate": metrics.hit_rate}
            for name, metrics in sorted(self.tenants.items())
        }
        return result


@dataclass(slots=True)
class _Entry:
    tokens: int
    expires_at: float | None
    inserted_at: float


def simulate(
    trace: list[Request],
    capacity_tokens: int,
    policy: Policy,
    prefill_ms_per_token: float = 0.02,
    hit_overhead_ms: float = 1.0,
) -> SimulationResult:
    if capacity_tokens < 0:
        raise ValueError("capacity_tokens must be non-negative")
    if prefill_ms_per_token < 0 or hit_overhead_ms < 0:
        raise ValueError("latency parameters must be non-negative")
    requests = validate_trace(trace)
    cache: OrderedDict[tuple[str, str], _Entry] = OrderedDict()
    occupancy = peak = hits = hit_tokens = requested_tokens = saved = 0
    evictions = expirations = rejected = 0
    latencies: list[float] = []
    tenant_stats: dict[str, TenantMetrics] = defaultdict(TenantMetrics)

    def remove(key: tuple[str, str], expired: bool = False) -> None:
        nonlocal occupancy, expirations
        entry = cache.pop(key)
        occupancy -= entry.tokens
        if expired:
            expirations += 1

    for request in requests:
        now = request.arrival
        # Expiration is evaluated before lookup at the exact arrival timestamp.
        for key, entry in list(cache.items()):
            if entry.expires_at is not None and entry.expires_at <= now:
                remove(key, expired=True)
        key = (request.tenant, request.prefix)
        tenant = tenant_stats[request.tenant]
        tenant.requests += 1
        tenant.requested_tokens += request.tokens
        requested_tokens += request.tokens
        entry = cache.get(key)
        if entry is not None:
            hits += 1
            tenant.hits += 1
            matched = min(entry.tokens, request.tokens)
            hit_tokens += matched
            saved += matched
            tenant.hit_tokens += matched
            tenant.saved_prefill_tokens += matched
            if policy.ttl is not None:
                entry.expires_at = now + policy.ttl
            cache.move_to_end(key)
            latencies.append(hit_overhead_ms)
            continue

        tenant.misses += 1
        latencies.append(hit_overhead_ms + request.tokens * prefill_ms_per_token)
        if request.tokens > capacity_tokens:
            rejected += 1
            continue
        if policy.admission == "priority" and request.priority < policy.min_priority:
            rejected += 1
            continue
        # TTL admission avoids entries whose configured lifetime is absent (guarded by Policy).
        if policy.admission == "ttl" and policy.ttl is None:
            rejected += 1
            continue
        expires_at = now + policy.ttl if policy.ttl is not None else None
        cache[key] = _Entry(request.tokens, expires_at, now)
        occupancy += request.tokens
        while occupancy > capacity_tokens:
            if policy.eviction == "lru":
                victim = next(iter(cache))
            else:
                victim = min(
                    cache,
                    key=lambda item: (
                        cache[item].expires_at
                        if cache[item].expires_at is not None
                        else float("inf"),
                        cache[item].inserted_at,
                        item[0],
                        item[1],
                    ),
                )
            remove(victim)
            evictions += 1
        peak = max(peak, occupancy)

    rates = [metrics.hit_rate for metrics in tenant_stats.values()]
    sum_rates = sum(rates)
    fairness = (
        (sum_rates * sum_rates / (len(rates) * sum(rate * rate for rate in rates)))
        if rates and any(rates)
        else 1.0
    )
    ordered = sorted(latencies)
    p95 = ordered[max(0, (95 * len(ordered) + 99) // 100 - 1)] if ordered else 0.0
    return SimulationResult(
        policy=policy.name,
        capacity_tokens=capacity_tokens,
        requests=len(requests),
        hits=hits,
        misses=len(requests) - hits,
        hit_tokens=hit_tokens,
        requested_tokens=requested_tokens,
        saved_prefill_tokens=saved,
        evictions=evictions,
        expirations=expirations,
        admission_rejections=rejected,
        peak_occupancy_tokens=peak,
        final_occupancy_tokens=occupancy,
        hit_rate=hits / len(requests) if requests else 0.0,
        token_hit_rate=hit_tokens / requested_tokens if requested_tokens else 0.0,
        mean_latency_ms=sum(latencies) / len(latencies) if latencies else 0.0,
        p95_latency_ms=p95,
        tenants=dict(tenant_stats),
        jain_fairness=fairness,
    )


def policy_sweep(ttl: float = 10.0, min_priority: int = 2) -> list[Policy]:
    return [
        Policy("lru-always", "lru"),
        Policy("ttl-admission", "lru", "ttl", ttl),
        Policy("ttl-eviction", "ttl", "always", ttl),
        Policy("priority-admission", "lru", "priority", ttl, min_priority),
    ]
