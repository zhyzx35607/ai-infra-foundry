"""Deterministic discrete-event engine for inference microbatch queues."""

from __future__ import annotations

import math
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from typing import Any, Literal


@dataclass(frozen=True, slots=True)
class Request:
    request_id: str
    arrival_time: float
    deadline: float
    work: float = 1.0


@dataclass(frozen=True, slots=True)
class Cancellation:
    request_id: str
    time: float


@dataclass(frozen=True, slots=True)
class BatchPolicy:
    mode: Literal["fixed_window", "maximum_wait", "size_triggered"]
    max_batch_size: int = 8
    window: float = 1.0
    max_wait: float = 1.0


@dataclass(frozen=True, slots=True)
class ServiceModel:
    fixed_overhead: float = 0.0
    per_work_time: float = 1.0
    per_request_time: float = 0.0
    work_aggregation: Literal["sum", "max"] = "sum"

    def duration(self, requests: tuple[Request, ...]) -> float:
        work = [request.work for request in requests]
        aggregate = sum(work) if self.work_aggregation == "sum" else max(work, default=0.0)
        return self.fixed_overhead + self.per_work_time * aggregate + self.per_request_time * len(requests)


@dataclass(frozen=True, slots=True)
class RequestResult:
    request_id: str
    arrival_time: float
    deadline: float
    start_time: float | None
    completion_time: float | None
    canceled: bool
    deadline_missed: bool
    latency: float | None


@dataclass(frozen=True, slots=True)
class SimulationResult:
    requests: tuple[RequestResult, ...]
    batch_sizes: tuple[int, ...]
    batch_count: int
    completed: int
    canceled: int
    deadline_misses: int
    offered: int
    busy_time: float
    elapsed_time: float
    utilization: float
    queued_peak: int

    def to_dict(self) -> dict[str, object]:
        latencies = sorted(row.latency for row in self.requests if row.latency is not None and not row.canceled)
        batch_counts = {size: self.batch_sizes.count(size) for size in sorted(set(self.batch_sizes))}
        accounted = self.completed + self.canceled
        return {
            "accounting": {
                "submitted": self.offered,
                "completed": self.completed,
                "cancelled": self.canceled,
                "deadline_missed": self.deadline_misses,
                "unserved": self.offered - accounted,
                "queue_peak": self.queued_peak,
            },
            "latency": {
                "count": len(latencies),
                "mean": sum(latencies) / len(latencies) if latencies else 0.0,
                "p50": _percentile(latencies, 0.50),
                "p95": _percentile(latencies, 0.95),
                "p99": _percentile(latencies, 0.99),
            },
            "deadline_misses": self.deadline_misses,
            "deadline_miss_rate": self.deadline_misses / self.offered if self.offered else 0.0,
            "throughput": self.completed / self.elapsed_time if self.elapsed_time > 0 else 0.0,
            "utilization": self.utilization,
            "busy_time": self.busy_time,
            "elapsed_time": self.elapsed_time,
            "batches": self.batch_count,
            "batch_sizes": {
                "count": self.batch_count,
                "mean": sum(self.batch_sizes) / self.batch_count if self.batch_count else 0.0,
                "distribution": {str(size): count for size, count in batch_counts.items()},
            },
            "requests": [
                {
                    "id": row.request_id,
                    "arrival_time": row.arrival_time,
                    "deadline": row.deadline,
                    "start_time": row.start_time,
                    "completion_time": row.completion_time,
                    "latency": row.latency,
                    "canceled": row.canceled,
                    "deadline_missed": row.deadline_missed,
                }
                for row in self.requests
            ],
        }


@dataclass(slots=True)
class _State:
    request: Request
    started: float | None = None
    completed: float | None = None
    canceled: bool = False
    dispatched: bool = False


def _run_typed(
    requests: Iterable[Request],
    cancellations: Iterable[Cancellation] = (),
    policy: BatchPolicy = BatchPolicy("maximum_wait"),
    service: ServiceModel = ServiceModel(),
    duration: float | None = None,
) -> SimulationResult:
    """Simulate one server, preserving stable ordering for equal-time events.

    Cancellation at a timestamp takes effect before completion or dispatch at
    that timestamp. In-service cancellation is recorded but does not preempt
    service. Queue admission and batching use arrival-time then request-id order.
    """
    if duration is not None and (not math.isfinite(duration) or duration < 0):
        raise ValueError("duration must be finite and non-negative")
    reqs = tuple(r for r in requests if duration is None or r.arrival_time <= duration)
    cancels = tuple(c for c in cancellations if duration is None or c.time <= duration)
    _validate(reqs, cancels, policy, service)
    states = {r.request_id: _State(r) for r in reqs}
    pending_arrivals = sorted(reqs, key=lambda r: (r.arrival_time, r.request_id))
    pending_cancels = sorted(cancels, key=lambda c: (c.time, c.request_id))
    arrivals = iter(pending_arrivals)
    cancel_iter = iter(pending_cancels)
    next_arrival = next(arrivals, None)
    next_cancel = next(cancel_iter, None)
    queue: list[_State] = []
    active: tuple[_State, ...] = ()
    service_end: float | None = None
    batches: list[int] = []
    busy_time = 0.0
    queued_peak = 0
    now = min(
        [x for x in (next_arrival.arrival_time if next_arrival else None, next_cancel.time if next_cancel else None) if x is not None],
        default=0.0,
    )

    while next_arrival is not None or next_cancel is not None or service_end is not None or queue:
        batch_time = _release_time(
            queue,
            policy,
            flush=next_arrival is None and next_cancel is None,
        )
        times = [x for x in (
            next_arrival.arrival_time if next_arrival else None,
            next_cancel.time if next_cancel else None,
            service_end,
            batch_time if active == () and queue else None,
        ) if x is not None]
        if not times:
            break
        now = min(times)

        # Cancellation wins ties with service completion and batch release.
        while next_cancel is not None and next_cancel.time <= now:
            state = states[next_cancel.request_id]
            if state.completed is None and not state.canceled:
                state.canceled = True
                if not state.dispatched:
                    queue = [item for item in queue if item is not state]
            next_cancel = next(cancel_iter, None)

        while next_arrival is not None and next_arrival.arrival_time <= now:
            state = states[next_arrival.request_id]
            if not state.canceled:
                queue.append(state)
                queue.sort(key=lambda item: (item.request.arrival_time, item.request.request_id))
                queued_peak = max(queued_peak, len(queue))
            next_arrival = next(arrivals, None)

        if service_end is not None and service_end <= now:
            for state in active:
                state.completed = service_end
            active = ()
            service_end = None

        # Dispatch when eligible. A full size-triggered batch releases now.
        if not active and queue:
            release = _release_time(
                queue,
                policy,
                flush=next_arrival is None and next_cancel is None,
            )
            if release is not None and release <= now:
                count = min(len(queue), policy.max_batch_size)
                active = tuple(queue[:count])
                del queue[:count]
                for state in active:
                    state.started = now
                    state.dispatched = True
                batches.append(count)
                duration = service.duration(tuple(state.request for state in active))
                service_end = now + duration
                busy_time += duration
                # Zero-duration work must complete in this iteration.

        # Avoid an infinite loop for zero-duration batches by completing them now.
        if service_end is not None and service_end <= now:
            for state in active:
                state.completed = service_end
            active = ()
            service_end = None

    request_results = []
    for request in sorted(reqs, key=lambda r: (r.arrival_time, r.request_id)):
        state = states[request.request_id]
        latency = None if state.completed is None else state.completed - request.arrival_time
        request_results.append(RequestResult(
            request.request_id, request.arrival_time, request.deadline,
            state.started, state.completed, state.canceled,
            state.completed is not None and not state.canceled and state.completed > request.deadline,
            latency,
        ))
    completed = sum(state.completed is not None and not state.canceled for state in states.values())
    canceled_count = sum(state.canceled for state in states.values())
    deadline_misses = sum(row.deadline_missed for row in request_results if not row.canceled)
    first_arrival = min((r.arrival_time for r in reqs), default=0.0)
    event_times = [r.arrival_time for r in reqs]
    event_times.extend(c.time for c in cancels)
    event_times.extend(r.completion_time for r in request_results if r.completion_time is not None)
    elapsed = max(event_times, default=first_arrival) - first_arrival
    utilization = busy_time / elapsed if elapsed > 0 else 0.0
    return SimulationResult(
        tuple(request_results), tuple(batches), len(batches), completed,
        canceled_count, deadline_misses, len(reqs), busy_time, elapsed,
        utilization, queued_peak,
    )


def _release_time(queue: list[_State], policy: BatchPolicy, flush: bool = False) -> float | None:
    if not queue:
        return None
    if policy.mode == "fixed_window":
        oldest = queue[0].request.arrival_time
        return (int(oldest // policy.window) + 1) * policy.window
    if policy.mode == "maximum_wait":
        return queue[0].request.arrival_time + policy.max_wait
    if len(queue) >= policy.max_batch_size:
        return queue[0].request.arrival_time
    if flush:
        return queue[0].request.arrival_time
    # A size trigger still needs a bounded partial-batch flush to avoid
    # stranding the tail of finite workloads.
    return queue[0].request.arrival_time + policy.max_wait if policy.max_wait > 0 else None


def _percentile(values: list[float], fraction: float) -> float:
    if not values:
        return 0.0
    position = (len(values) - 1) * fraction
    lower = math.floor(position)
    upper = math.ceil(position)
    return values[lower] + (values[upper] - values[lower]) * (position - lower)


def simulate(scenario: dict[str, object]) -> dict[str, object]:
    """Adapt a complete scenario mapping to the public mapping API."""
    return run_simulation(
        scenario.get("requests", []),
        scenario.get("cancellations", []),
        scenario.get("policy", {}),
        scenario.get("service", scenario.get("service_model", {})),
        scenario.get("duration"),
    )


def _validate(requests: tuple[Request, ...], cancellations: tuple[Cancellation, ...], policy: BatchPolicy, service: ServiceModel) -> None:
    ids = [request.request_id for request in requests]
    if len(ids) != len(set(ids)):
        raise ValueError("request_id values must be unique")
    by_id = set(ids)
    for request in requests:
        if not all(math.isfinite(value) for value in (request.arrival_time, request.deadline, request.work)):
            raise ValueError(f"invalid request {request.request_id!r}")
        if not request.request_id or request.arrival_time < 0 or request.deadline < request.arrival_time or request.work < 0:
            raise ValueError(f"invalid request {request.request_id!r}")
    for cancellation in cancellations:
        if cancellation.request_id not in by_id:
            raise ValueError(f"cancellation references unknown request {cancellation.request_id!r}")
        if not math.isfinite(cancellation.time) or cancellation.time < 0:
            raise ValueError("cancellation time must be finite and non-negative")
    if policy.mode not in ("fixed_window", "maximum_wait", "size_triggered"):
        raise ValueError(f"unsupported batching mode {policy.mode!r}")
    if policy.max_batch_size < 1:
        raise ValueError("max_batch_size must be positive")
    if policy.mode == "fixed_window" and (not math.isfinite(policy.window) or policy.window <= 0):
        raise ValueError("window must be finite and positive")
    if not math.isfinite(policy.max_wait) or policy.max_wait < 0:
        raise ValueError("max_wait must be finite and non-negative")
    service_values = (service.fixed_overhead, service.per_work_time, service.per_request_time)
    if not all(math.isfinite(value) for value in service_values) or min(service_values) < 0:
        raise ValueError("service-time parameters must be finite and non-negative")
    if service.work_aggregation not in ("sum", "max"):
        raise ValueError("work_aggregation must be 'sum' or 'max'")


def run_simulation(
    requests: Iterable[Mapping[str, Any]],
    cancellations: Iterable[Mapping[str, Any]],
    policy: Mapping[str, Any],
    service: Mapping[str, Any],
    duration: float | None = None,
) -> dict[str, Any]:
    """Run a scenario represented by mappings and return JSON-ready metrics.

    Request mappings accept ``id``/``request_id`` and ``arrival``/
    ``arrival_time``. Deadlines are absolute simulation times. Policy mappings
    accept ``mode``/``type`` and ``max_batch``/``max_batch_size``. The optional
    duration limits arrivals and cancellations, then the admitted workload is
    drained to completion.
    """
    parsed_requests = []
    for row in requests:
        request_id = row.get("id", row.get("request_id"))
        arrival = float(row.get("arrival", row.get("arrival_time", 0.0)))
        deadline = float(row.get("deadline", 1e300))
        parsed_requests.append(Request(str(request_id or ""), arrival, deadline, float(row.get("work", row.get("service_time", 1.0)))))
    parsed_cancellations = [
        Cancellation(str(row.get("request_id", row.get("id", ""))), float(row.get("time", 0.0)))
        for row in cancellations
    ]
    mode = str(policy.get("mode", policy.get("type", "maximum_wait")))
    parsed_policy = BatchPolicy(
        mode=mode,  # type: ignore[arg-type]
        max_batch_size=int(policy.get("max_batch", policy.get("max_batch_size", 8))),
        window=float(policy.get("window", policy.get("window_size", 1.0))),
        max_wait=float(policy.get("max_wait", 1.0)),
    )
    model_type = str(service.get("type", "batch"))
    aggregation = str(service.get("work_aggregation", "max" if model_type == "per_request" else "sum"))
    parsed_service = ServiceModel(
        fixed_overhead=float(service.get("base_time", service.get("fixed_overhead", 0.0))),
        per_work_time=float(service.get("per_item_time", service.get("per_work_time", 1.0 if model_type == "per_request" else 0.0))),
        per_request_time=float(service.get("per_request_time", 0.0)),
        work_aggregation=aggregation,  # type: ignore[arg-type]
    )
    return _run_typed(parsed_requests, parsed_cancellations, parsed_policy, parsed_service, duration).to_dict()
