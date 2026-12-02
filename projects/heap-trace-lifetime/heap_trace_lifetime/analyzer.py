"""Streaming heap trace reconstruction and bounded cohort aggregation."""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass, field
from typing import Any, Literal

MalformedPolicy = Literal["error", "skip"]
Grouping = Literal["size", "stack", "tag"]

# Half-open duration ranges in nanoseconds. The last range is open-ended.
LIFETIME_BUCKETS: tuple[tuple[int, int | None], ...] = (
    (0, 1_000),
    (1_000, 10_000),
    (10_000, 100_000),
    (100_000, 1_000_000),
    (1_000_000, 10_000_000),
    (10_000_000, 100_000_000),
    (100_000_000, None),
)


class AnalysisError(ValueError):
    """Invalid event or inconsistent allocation identity."""


@dataclass(frozen=True)
class AnalyzerConfig:
    malformed: MalformedPolicy = "error"
    grouping: Grouping = "size"
    max_cohorts: int = 256

    def __post_init__(self) -> None:
        if self.malformed not in ("error", "skip"):
            raise ValueError("malformed must be 'error' or 'skip'")
        if self.grouping not in ("size", "stack", "tag"):
            raise ValueError("grouping must be 'size', 'stack', or 'tag'")
        if self.max_cohorts < 1:
            raise ValueError("max_cohorts must be positive")


@dataclass
class _Allocation:
    size: int
    timestamp: int
    stack: str | None
    tag: str | None


@dataclass
class _Cohort:
    allocations: int = 0
    freed: int = 0
    live: int = 0
    live_bytes: int = 0
    lifetime_total_ns: int = 0
    lifetime_max_ns: int = 0
    peak_live_bytes: int = 0
    lifetime_histogram: list[int] = field(default_factory=lambda: [0] * len(LIFETIME_BUCKETS))

    def json(self, key: str) -> dict[str, Any]:
        return {
            "key": key,
            "allocations": self.allocations,
            "freed": self.freed,
            "live_allocations": self.live,
            "live_bytes": self.live_bytes,
            "peak_live_bytes": self.peak_live_bytes,
            "lifetime_total_ns": self.lifetime_total_ns,
            "lifetime_max_ns": self.lifetime_max_ns,
            "lifetime_histogram": self.lifetime_histogram,
        }


class Analyzer:
    """Consumes events incrementally and keeps only live identities and bounded cohorts."""

    def __init__(self, config: AnalyzerConfig | None = None) -> None:
        self.config = config or AnalyzerConfig()
        self.live: dict[str, _Allocation] = {}
        self.cohorts: dict[str, _Cohort] = {}
        self.other = _Cohort()
        self.live_bytes = 0
        self.peak_bytes = 0
        self.peak_timestamp: int | None = None
        self.events = 0
        self.allocations = 0
        self.frees = 0
        self.malformed_events = 0
        self.diagnostics: list[dict[str, Any]] = []
        self.diagnostics_dropped = 0
        self.last_timestamp: int | None = None
        self.out_of_order_events = 0

    def consume(self, event: Any, line_number: int | None = None) -> None:
        self.events += 1
        try:
            self._consume(event)
        except AnalysisError as exc:
            if self.config.malformed == "error":
                self.events -= 1
                prefix = f"line {line_number}: " if line_number is not None else ""
                raise AnalysisError(prefix + str(exc)) from exc
            self.malformed_events += 1
            self._diagnostic({"line": line_number, "message": str(exc)})

    def _consume(self, event: Any) -> None:
        if not isinstance(event, dict):
            raise AnalysisError("event must be a JSON object")
        kind = event.get("type", event.get("event"))
        timestamp = event.get("timestamp", event.get("ts"))
        if isinstance(timestamp, bool) or not isinstance(timestamp, int) or timestamp < 0:
            raise AnalysisError("timestamp must be a non-negative integer")
        if self.last_timestamp is not None and timestamp < self.last_timestamp:
            self.out_of_order_events += 1
            self._diagnostic({"message": "out-of-order timestamp", "timestamp": timestamp})
        self.last_timestamp = timestamp
        if kind in ("alloc", "allocation", "malloc"):
            self._allocate(event, timestamp)
        elif kind in ("free", "deallocation", "release"):
            self._free(event, timestamp)
        else:
            raise AnalysisError("type must be alloc or free")

    def _allocate(self, event: dict[str, Any], timestamp: int) -> None:
        identity = event.get("id")
        size = event.get("size")
        if not isinstance(identity, (str, int)) or isinstance(identity, bool) or str(identity) == "":
            raise AnalysisError("allocation id must be a non-empty string or integer")
        identity = str(identity)
        if identity in self.live:
            raise AnalysisError(f"duplicate live allocation id {identity!r}")
        if isinstance(size, bool) or not isinstance(size, int) or size < 0:
            raise AnalysisError("allocation size must be a non-negative integer")
        stack = event.get("stack")
        tag = event.get("tag")
        if stack is not None and not isinstance(stack, (str, int)):
            raise AnalysisError("stack must be a string or integer")
        if tag is not None and not isinstance(tag, (str, int)):
            raise AnalysisError("tag must be a string or integer")
        allocation = _Allocation(size, timestamp, None if stack is None else str(stack), None if tag is None else str(tag))
        self.live[identity] = allocation
        self.live_bytes += size
        self.allocations += 1
        cohort = self._cohort(allocation)
        cohort.allocations += 1
        cohort.live += 1
        cohort.live_bytes += size
        cohort.peak_live_bytes = max(cohort.peak_live_bytes, cohort.live_bytes)
        if self.live_bytes > self.peak_bytes:
            self.peak_bytes = self.live_bytes
            self.peak_timestamp = timestamp

    def _free(self, event: dict[str, Any], timestamp: int) -> None:
        identity = event.get("id")
        if not isinstance(identity, (str, int)) or isinstance(identity, bool) or str(identity) == "":
            raise AnalysisError("free id must be a non-empty string or integer")
        identity = str(identity)
        allocation = self.live.get(identity)
        if allocation is None:
            raise AnalysisError(f"free references unknown allocation id {identity!r}")
        if timestamp < allocation.timestamp:
            raise AnalysisError(f"free timestamp precedes allocation {identity!r}")
        del self.live[identity]
        self.live_bytes -= allocation.size
        self.frees += 1
        duration = timestamp - allocation.timestamp
        cohort = self._cohort(allocation)
        cohort.freed += 1
        cohort.live -= 1
        cohort.live_bytes -= allocation.size
        cohort.lifetime_total_ns += duration
        cohort.lifetime_max_ns = max(cohort.lifetime_max_ns, duration)
        cohort.lifetime_histogram[_bucket_index(duration)] += 1

    def _key(self, allocation: _Allocation) -> str:
        if self.config.grouping == "size":
            return _size_bucket(allocation.size)
        value = allocation.stack if self.config.grouping == "stack" else allocation.tag
        return "<missing>" if value is None else value

    def _diagnostic(self, item: dict[str, Any]) -> None:
        if len(self.diagnostics) < 100:
            self.diagnostics.append(item)
        else:
            self.diagnostics_dropped += 1

    def _cohort(self, allocation: _Allocation) -> _Cohort:
        key = self._key(allocation)
        if key in self.cohorts:
            return self.cohorts[key]
        if len(self.cohorts) >= self.config.max_cohorts:
            key = "<other>"
            return self.cohorts.setdefault(key, self.other)
        cohort = _Cohort()
        self.cohorts[key] = cohort
        return cohort

    def summary(self) -> dict[str, Any]:
        return {
            "events": self.events,
            "allocations": self.allocations,
            "frees": self.frees,
            "malformed_events": self.malformed_events,
            "out_of_order_events": self.out_of_order_events,
            "live_allocations": len(self.live),
            "live_bytes": self.live_bytes,
            "peak_bytes": self.peak_bytes,
            "peak_timestamp": self.peak_timestamp,
            "grouping": self.config.grouping,
            "lifetime_buckets_ns": [
                {"min_inclusive": lo, "max_exclusive": hi} for lo, hi in LIFETIME_BUCKETS
            ],
            "lifetime_histogram": self._merged_histogram(),
            "cohorts": [cohort.json(key) for key, cohort in sorted(self.cohorts.items())],
            "diagnostics": self.diagnostics,
            "diagnostics_dropped": self.diagnostics_dropped,
            "live_allocations_at_end": [
                {"id": identity, "size": item.size, "timestamp": item.timestamp, "stack": item.stack, "tag": item.tag}
                for identity, item in sorted(self.live.items())
            ],
        }

    def _merged_histogram(self) -> list[int]:
        totals = [0] * len(LIFETIME_BUCKETS)
        for cohort in self.cohorts.values():
            for index, count in enumerate(cohort.lifetime_histogram):
                totals[index] += count
        return totals


def _bucket_index(duration: int) -> int:
    for index, (lower, upper) in enumerate(LIFETIME_BUCKETS):
        if duration >= lower and (upper is None or duration < upper):
            return index
    raise AssertionError("lifetime bucket definitions do not cover duration")


def _size_bucket(size: int) -> str:
    if size == 0:
        return "0"
    power = size.bit_length() - 1
    lower = 1 << power
    upper = (lower << 1) - 1
    return f"{lower}-{upper}"


def analyze(events: Iterable[Any], config: AnalyzerConfig | None = None) -> dict[str, Any]:
    analyzer = Analyzer(config)
    for index, event in enumerate(events, 1):
        analyzer.consume(event, index)
    return analyzer.summary()
