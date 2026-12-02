"""Bounded JSONL parsing and perf counter multiplexing analysis."""
from __future__ import annotations

import json
from collections import defaultdict
from dataclasses import dataclass
from typing import Any, Iterable

MAX_LINE_BYTES = 64 * 1024
MAX_RECORDS = 1_000_000
MAX_NAME_CHARS = 256


@dataclass(frozen=True)
class Sample:
    group: str
    event: str
    count: int
    enabled: int
    running: int
    width: int


def parse_jsonl(lines: Iterable[str]) -> tuple[list[Sample], list[str]]:
    samples: list[Sample] = []
    errors: list[str] = []
    for number, line in enumerate(lines, 1):
        if number > MAX_RECORDS:
            errors.append(f"line {number}: record limit exceeded")
            break
        if len(line.encode("utf-8")) > MAX_LINE_BYTES:
            errors.append(f"line {number}: line exceeds {MAX_LINE_BYTES} bytes")
            continue
        try:
            value: Any = json.loads(line)
            if not isinstance(value, dict):
                raise ValueError("record must be a JSON object")
            group, event = value["group"], value["event"]
            if not isinstance(group, str) or not isinstance(event, str) or not group or not event:
                raise ValueError("group and event must be non-empty strings")
            if len(group) > MAX_NAME_CHARS or len(event) > MAX_NAME_CHARS:
                raise ValueError("group and event names are limited to 256 characters")
            fields = [value[k] for k in ("count", "enabled", "running", "width")]
            if any(type(item) is not int for item in fields):
                raise ValueError("count, enabled, running, and width must be integers")
            count, enabled, running, width = fields
            if count < 0 or enabled < 0 or running < 0 or not 1 <= width <= 64:
                raise ValueError("count/durations must be non-negative and width must be 1..64")
            if count >= 1 << width:
                raise ValueError("count does not fit declared counter width")
            samples.append(Sample(group, event, count, enabled, running, width))
        except (json.JSONDecodeError, KeyError, ValueError, TypeError) as exc:
            errors.append(f"line {number}: {exc}")
    return samples, errors


def analyze(samples: Iterable[Sample], errors: list[str] | None = None) -> dict[str, Any]:
    previous: dict[tuple[str, str], tuple[int, int]] = {}
    events: dict[tuple[str, str], dict[str, Any]] = {}
    groups: dict[str, dict[str, Any]] = defaultdict(lambda: {"samples": 0, "enabled": 0, "running": 0})
    diagnostics = list(errors or [])
    for sample in samples:
        key = (sample.group, sample.event)
        event = events.setdefault(key, {"samples": 0, "raw_delta": 0, "scaled_count": 0,
                                        "enabled": 0, "running": 0, "wraps": 0,
                                        "uncertainty": set()})
        group = groups[sample.group]
        event["samples"] += 1
        group["samples"] += 1
        if sample.running > sample.enabled:
            event["uncertainty"].add("running_exceeds_enabled")
            diagnostics.append(f"{sample.group}/{sample.event}: running exceeds enabled")
            continue
        old = previous.get(key)
        if old is None:
            delta = sample.count
        else:
            old_count, old_width = old
            if old_width != sample.width:
                event["uncertainty"].add("counter_width_changed")
                diagnostics.append(f"{sample.group}/{sample.event}: counter width changed")
                previous[key] = (sample.count, sample.width)
                continue
            delta = (sample.count - old_count) % (1 << sample.width)
            if sample.count < old_count:
                event["wraps"] += 1
        previous[key] = (sample.count, sample.width)
        event["enabled"] += sample.enabled
        event["running"] += sample.running
        group["enabled"] += sample.enabled
        group["running"] += sample.running
        if sample.running == 0:
            event["uncertainty"].add("zero_running")
            diagnostics.append(f"{sample.group}/{sample.event}: zero running time; count not estimable")
            continue
        event["raw_delta"] += delta
        # Python integers are arbitrary precision; ceil division keeps the estimate integral.
        scaled = (delta * sample.enabled + sample.running // 2) // sample.running
        event["scaled_count"] += scaled
        if sample.running < sample.enabled:
            event["uncertainty"].add("multiplexed")
    result_events = []
    for (group_name, event_name), data in sorted(events.items()):
        enabled, running = data["enabled"], data["running"]
        data["running_ratio"] = running / enabled if enabled else None
        data["uncertainty"] = sorted(data["uncertainty"])
        data["estimated_scaling_impact"] = data["scaled_count"] - data["raw_delta"]
        result_events.append({"group": group_name, "event": event_name, **data})
    result_groups = []
    for name, data in sorted(groups.items()):
        enabled, running = data["enabled"], data["running"]
        data["running_ratio"] = running / enabled if enabled else None
        data["uncertainty"] = ["partial_scheduling"] if running and running < enabled else (["no_running_time"] if not running else [])
        result_groups.append({"group": name, **data})
    result_events.sort(key=lambda e: (-e["estimated_scaling_impact"], e["group"], e["event"]))
    return {"events": result_events, "groups": result_groups, "diagnostics": diagnostics}
