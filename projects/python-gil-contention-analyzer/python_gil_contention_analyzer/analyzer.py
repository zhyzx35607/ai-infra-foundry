"""Reconstruct GIL and scheduler intervals and attribute contention."""

from __future__ import annotations

from collections import defaultdict
from typing import Any

from .parser import Event


def _duration(start: int, end: int) -> int:
    return max(0, end - start)


def _percentile(samples: list[int], fraction: float) -> int:
    if not samples:
        return 0
    ordered = sorted(samples)
    return ordered[min(len(ordered) - 1, int((len(ordered) - 1) * fraction + 0.999999))]


def analyze(events: list[Event]) -> dict[str, Any]:
    """Return stable aggregate metrics and reconstructed per-thread intervals."""
    ordered = sorted(enumerate(events), key=lambda pair: (pair[1].timestamp_ns, pair[0]))
    diagnostics: list[dict[str, Any]] = []
    if any(events[i].timestamp_ns > events[i + 1].timestamp_ns for i in range(len(events) - 1)):
        diagnostics.append({"code": "clock_order", "detail": "timestamp sort applied"})
    threads: dict[str, dict[str, Any]] = {}
    timelines: dict[str, list[dict[str, Any]]] = defaultdict(list)
    regions: dict[str, dict[str, dict[str, int]]] = defaultdict(lambda: defaultdict(lambda: {"hold_ns": 0, "wait_ns": 0, "overlap_ns": 0}))
    runnable: set[int] = set()
    runnable_since: dict[int, int] = {}
    blocked_starts: dict[int, int] = {}
    pending: dict[int, tuple[int, str | None]] = {}
    owner: tuple[int, int, str | None] | None = None
    waits: dict[int, list[int]] = defaultdict(list)
    holds: dict[int, list[int]] = defaultdict(list)
    trace_start = ordered[0][1].timestamp_ns if ordered else 0
    trace_end = trace_start

    def thread(thread_id: int) -> dict[str, Any]:
        return threads.setdefault(str(thread_id), {"thread_id": thread_id, "wait_ns": 0, "hold_ns": 0, "blocked_ns": 0, "overlap_ns": 0, "acquire_count": 0, "handoffs": 0, "wait_samples_ns": [], "hold_samples_ns": [], "intervals": [], "regions": {}})

    def add_interval(thread_id: int, state: str, start: int, end: int, region: str | None = None, **extra: Any) -> None:
        item = {"thread_id": thread_id, "state": state, "start_ns": start, "end_ns": end, "duration_ns": _duration(start, end)}
        if region is not None:
            item["code_region"] = region
        item.update(extra)
        timelines[str(thread_id)].append(item)
        thread(thread_id)["intervals"].append(item)

    def close_owner(active: tuple[int, int, str | None], end: int) -> None:
        nonlocal owner
        tid, start, region = active
        span = _duration(start, end)
        holds[tid].append(span)
        record = thread(tid)
        record["hold_ns"] += span
        record["hold_samples_ns"].append(span)
        contenders = runnable - {tid}
        overlap_by_thread = {}
        for contender in contenders:
            runnable_start = runnable_since.get(contender, start)
            overlap_by_thread[contender] = _duration(max(start, runnable_start), end)
        overlap = sum(overlap_by_thread.values())
        record["overlap_ns"] += overlap
        add_interval(tid, "gil_hold", start, end, region, contending_threads=len(contenders), overlap_ns=overlap)
        if region:
            regions[str(tid)][region]["hold_ns"] += span
            regions[str(tid)][region]["overlap_ns"] += overlap
        for contender in contenders:
            thread(contender)["handoffs"] += 1
            if contender in pending:
                thread(contender)["overlap_ns"] += overlap_by_thread[contender]
                _, wait_region = pending[contender]
                if wait_region:
                    regions[str(contender)][wait_region]["overlap_ns"] += overlap_by_thread[contender]
                if overlap_by_thread[contender]:
                    add_interval(
                        contender,
                        "gil_wait",
                        pending[contender][0],
                        end,
                        wait_region,
                        overlap_ns=overlap_by_thread[contender],
                    )

    for _, event in ordered:
        now = event.timestamp_ns
        trace_end = max(trace_end, now)
        tid = event.thread_id
        thread(tid)
        if event.event in {"thread_start", "runnable", "scheduled", "acquire"}:
            if tid not in runnable:
                runnable_since[tid] = now
            runnable.add(tid)
        if event.event in {"thread_start", "runnable", "scheduled", "acquire"} and tid in blocked_starts:
            start = blocked_starts.pop(tid)
            duration = _duration(start, now)
            thread(tid)["blocked_ns"] += duration
            add_interval(tid, "blocked", start, now)
        if event.event == "blocked":
            runnable.discard(tid)
            run_start = runnable_since.pop(tid, None)
            if run_start is not None:
                add_interval(tid, "runnable", run_start, now)
            blocked_starts.setdefault(tid, now)
            if tid in pending:
                wait_start, region = pending.pop(tid)
                wait = _duration(wait_start, now)
                thread(tid)["wait_ns"] += wait
                thread(tid)["wait_samples_ns"].append(wait)
                add_interval(tid, "gil_wait", wait_start, now, region)
                if region:
                    regions[str(tid)][region]["wait_ns"] += wait
                diagnostics.append({"code": "abandoned_wait", "timestamp_ns": now, "thread_id": tid})
            if owner and owner[0] == tid:
                close_owner(owner, now)
                owner = None
        elif event.event == "acquire":
            if tid in pending:
                diagnostics.append({"code": "duplicate_acquire", "timestamp_ns": now, "thread_id": tid})
            pending[tid] = (now, event.code_region)
            thread(tid)["acquire_count"] += 1
            if owner is None:
                at, region = pending.pop(tid)
                owner = (tid, now, region)
                waits[tid].append(_duration(at, now))
                thread(tid)["wait_ns"] += _duration(at, now)
                thread(tid)["wait_samples_ns"].append(_duration(at, now))
        elif event.event == "release":
            if owner and owner[0] == tid:
                close_owner(owner, now)
                owner = None
            else:
                diagnostics.append({"code": "unmatched_release", "timestamp_ns": now, "thread_id": tid})
                pending.pop(tid, None)
        elif event.event == "thread_end":
            runnable.discard(tid)
            run_start = runnable_since.pop(tid, None)
            if run_start is not None:
                add_interval(tid, "runnable", run_start, now)
            if tid in blocked_starts:
                start = blocked_starts.pop(tid)
                thread(tid)["blocked_ns"] += _duration(start, now)
                add_interval(tid, "blocked", start, now)
            if tid in pending:
                wait_start, region = pending.pop(tid)
                wait = _duration(wait_start, now)
                thread(tid)["wait_ns"] += wait
                thread(tid)["wait_samples_ns"].append(wait)
                add_interval(tid, "gil_wait", wait_start, now, region)
                if region:
                    regions[str(tid)][region]["wait_ns"] += wait
                diagnostics.append({"code": "incomplete_wait", "timestamp_ns": now, "thread_id": tid})
            if owner and owner[0] == tid:
                close_owner(owner, now)
                owner = None
        if owner is None and pending:
            next_tid = min(pending, key=lambda item: (pending[item][0], item))
            at, region = pending.pop(next_tid)
            wait = _duration(at, now)
            waits[next_tid].append(wait)
            thread(next_tid)["wait_ns"] += wait
            thread(next_tid)["wait_samples_ns"].append(wait)
            if wait:
                add_interval(next_tid, "gil_wait", at, now, region)
                if region:
                    regions[str(next_tid)][region]["wait_ns"] += wait
            owner = (next_tid, now, region)
    for tid, start in runnable_since.items():
        add_interval(tid, "runnable", start, trace_end)
        diagnostics.append({"code": "incomplete_runnable", "timestamp_ns": trace_end, "thread_id": tid})
    for tid, start in blocked_starts.items():
        thread(tid)["blocked_ns"] += _duration(start, trace_end)
        add_interval(tid, "blocked", start, trace_end)
        diagnostics.append({"code": "incomplete_block", "timestamp_ns": trace_end, "thread_id": tid})
    for tid, (start, region) in pending.items():
        wait = _duration(start, trace_end)
        thread(tid)["wait_ns"] += wait
        thread(tid)["wait_samples_ns"].append(wait)
        diagnostics.append({"code": "incomplete_wait", "timestamp_ns": trace_end, "thread_id": tid})
        add_interval(tid, "gil_wait", start, trace_end, region)
        if region:
            regions[str(tid)][region]["wait_ns"] += wait
    if owner:
        close_owner(owner, trace_end)
        diagnostics.append({"code": "incomplete_hold", "timestamp_ns": trace_end, "thread_id": owner[0]})

    for tid, record in threads.items():
        record["wait_samples_ns"] = sorted(record["wait_samples_ns"])
        record["hold_samples_ns"] = sorted(record["hold_samples_ns"])
        record["wait_p50_ns"] = _percentile(record["wait_samples_ns"], 0.50)
        record["wait_p95_ns"] = _percentile(record["wait_samples_ns"], 0.95)
        record["hold_p50_ns"] = _percentile(record["hold_samples_ns"], 0.50)
        record["hold_p95_ns"] = _percentile(record["hold_samples_ns"], 0.95)
        record["regions"] = {name: values for name, values in sorted(regions[tid].items())}
        timelines[tid].sort(key=lambda item: (item["start_ns"], item["state"]))
    return {
        "schema_version": 1,
        "window_start_ns": trace_start if events else None,
        "window_end_ns": trace_end if events else None,
        "process": {
            "observed_duration_ns": _duration(trace_start, trace_end),
            "ownership_ns": sum(item["hold_ns"] for item in threads.values()),
            "waiting_ns": sum(item["wait_ns"] for item in threads.values()),
            "blocking_ns": sum(item["blocked_ns"] for item in threads.values()),
            "overlap_ns_threads": sum(item["overlap_ns"] for item in threads.values()),
        },
        "threads": {key: threads[key] for key in sorted(threads)},
        "timelines": {key: timelines[key] for key in sorted(timelines)},
        "diagnostics": diagnostics,
    }
