"""Reconstruct scheduler and GIL intervals from timestamped trace events."""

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
    index = min(len(ordered) - 1, int((len(ordered) - 1) * fraction + 0.999999))
    return ordered[index]


def analyze(events: list[Event], *, max_diagnostics: int = 1_000) -> dict[str, Any]:
    """Reconstruct closed and right-censored intervals from parsed events.

    Events may arrive out of timestamp order; stable sorting is applied and reported.
    ``overlap_ns`` counts time exposed to GIL contention: the owner receives the
    union of its hold time with one or more queued acquirers, while each waiter
    receives its own wait/owner overlap. Thus the process thread-nanosecond total
    counts both sides of a contended interval.
    """
    if max_diagnostics < 0:
        raise ValueError("max_diagnostics must be non-negative")

    ordered = sorted(enumerate(events), key=lambda pair: (pair[1].timestamp_ns, pair[0]))
    diagnostics: list[dict[str, Any]] = []
    dropped_diagnostics = 0

    def diagnose(code: str, timestamp_ns: int | None = None, **detail: Any) -> None:
        nonlocal dropped_diagnostics
        item: dict[str, Any] = {"code": code}
        if timestamp_ns is not None:
            item["timestamp_ns"] = timestamp_ns
        item.update(detail)
        if len(diagnostics) < max_diagnostics:
            diagnostics.append(item)
        else:
            dropped_diagnostics += 1

    if any(
        events[index].timestamp_ns > events[index + 1].timestamp_ns
        for index in range(len(events) - 1)
    ):
        diagnose("clock_order", detail="timestamp sort applied")

    threads: dict[str, dict[str, Any]] = {}
    timelines: dict[str, list[dict[str, Any]]] = defaultdict(list)
    regions: dict[str, dict[str, dict[str, int]]] = defaultdict(
        lambda: defaultdict(lambda: {"hold_ns": 0, "wait_ns": 0, "overlap_ns": 0})
    )
    states: dict[int, tuple[str, int]] = {}
    pending: dict[int, dict[str, Any]] = {}
    owner: dict[str, Any] | None = None
    wait_samples: dict[int, list[int]] = defaultdict(list)
    hold_samples: dict[int, list[int]] = defaultdict(list)
    trace_start = ordered[0][1].timestamp_ns if ordered else 0
    trace_end = trace_start

    def thread(thread_id: int) -> dict[str, Any]:
        return threads.setdefault(
            str(thread_id),
            {
                "thread_id": thread_id,
                "run_ns": 0,
                "runnable_ns": 0,
                "blocked_ns": 0,
                "wait_ns": 0,
                "hold_ns": 0,
                "overlap_ns": 0,
                "acquire_count": 0,
                "contended_acquire_count": 0,
                "hold_count": 0,
                "wait_count": 0,
                "handoffs": 0,
                "wait_samples_ns": [],
                "hold_samples_ns": [],
                "intervals": [],
                "regions": {},
            },
        )

    def add_interval(
        thread_id: int,
        state: str,
        start: int,
        end: int,
        region: str | None = None,
        **extra: Any,
    ) -> None:
        item: dict[str, Any] = {
            "thread_id": thread_id,
            "state": state,
            "start_ns": start,
            "end_ns": end,
            "duration_ns": _duration(start, end),
        }
        if region is not None:
            item["code_region"] = region
        item.update(extra)
        timelines[str(thread_id)].append(item)
        thread(thread_id)["intervals"].append(item)

    def close_state(thread_id: int, end: int) -> None:
        active = states.pop(thread_id, None)
        if active is None:
            return
        state, start = active
        duration = _duration(start, end)
        metric = {"run": "run_ns", "runnable": "runnable_ns", "blocked": "blocked_ns"}[state]
        thread(thread_id)[metric] += duration
        add_interval(thread_id, state, start, end)

    def set_state(thread_id: int, state: str, now: int) -> None:
        if states.get(thread_id, (None, None))[0] == state:
            return
        close_state(thread_id, now)
        states[thread_id] = (state, now)

    def add_region(thread_id: int, region: str | None, metric: str, amount: int) -> None:
        if region is not None:
            regions[str(thread_id)][region][metric] += amount

    def accumulate_owner_overlap(end: int) -> None:
        if owner is None or owner["overlap_start"] is None:
            return
        amount = _duration(owner["overlap_start"], end)
        tid = owner["thread_id"]
        thread(tid)["overlap_ns"] += amount
        add_region(tid, owner["region"], "overlap_ns", amount)
        owner["overlap_ns"] += amount
        owner["overlap_start"] = None

    def finish_wait(thread_id: int, end: int, *, canceled: bool = False) -> None:
        request = pending.pop(thread_id)
        start = request["start_ns"]
        amount = _duration(start, end)
        record = thread(thread_id)
        record["wait_ns"] += amount
        record["wait_count"] += 1
        wait_samples[thread_id].append(amount)
        add_region(thread_id, request["region"], "wait_ns", amount)
        # Every pending acquisition exists only while a different thread owns the GIL.
        record["overlap_ns"] += amount
        add_region(thread_id, request["region"], "overlap_ns", amount)
        if request["was_contended"]:
            record["contended_acquire_count"] += 1
        if amount or request["was_contended"]:
            add_interval(
                thread_id,
                "gil_wait",
                start,
                end,
                request["region"],
                overlap_ns=amount,
                canceled=canceled,
            )

    def close_owner(end: int) -> int | None:
        """Close the current owner and return its id for handoff attribution."""
        nonlocal owner
        if owner is None:
            return None
        active = owner
        accumulate_owner_overlap(end)
        thread_id = active["thread_id"]
        amount = _duration(active["start_ns"], end)
        record = thread(thread_id)
        record["hold_ns"] += amount
        record["hold_count"] += 1
        hold_samples[thread_id].append(amount)
        add_region(thread_id, active["region"], "hold_ns", amount)
        add_interval(
            thread_id,
            "gil_hold",
            active["start_ns"],
            end,
            active["region"],
            overlap_ns=active["overlap_ns"],
            contending_threads=len(active["contenders"]),
        )
        owner = None
        return thread_id

    def grant_next(now: int, previous_owner: int | None = None) -> None:
        nonlocal owner
        if owner is not None or not pending:
            return
        next_id = min(pending, key=lambda item: (pending[item]["start_ns"], item))
        request = pending[next_id]
        finish_wait(next_id, now)
        if previous_owner is not None:
            thread(previous_owner)["handoffs"] += 1
        owner = {
            "thread_id": next_id,
            "start_ns": now,
            "region": request["region"],
            "overlap_start": now if pending else None,
            "overlap_ns": 0,
            "contenders": set(pending),
        }

    for _, event in ordered:
        now = event.timestamp_ns
        trace_end = max(trace_end, now)
        thread_id = event.thread_id
        thread(thread_id)

        if event.event == "thread_start":
            if thread_id in states:
                diagnose("duplicate_thread_start", now, thread_id=thread_id)
            else:
                set_state(thread_id, "runnable", now)
        elif event.event in {"run", "scheduled"}:
            set_state(thread_id, "run", now)
        elif event.event == "runnable":
            set_state(thread_id, "runnable", now)
        elif event.event == "blocked":
            set_state(thread_id, "blocked", now)
            if thread_id in pending:
                finish_wait(thread_id, now, canceled=True)
                if owner is not None and not pending:
                    accumulate_owner_overlap(now)
                diagnose("abandoned_wait", now, thread_id=thread_id)
            if owner is not None and owner["thread_id"] == thread_id:
                previous_owner = close_owner(now)
                grant_next(now, previous_owner)
        elif event.event == "acquire":
            if owner is not None and owner["thread_id"] == thread_id:
                diagnose("recursive_acquire", now, thread_id=thread_id)
                continue
            if thread_id in pending:
                diagnose("duplicate_acquire", now, thread_id=thread_id)
                continue
            set_state(thread_id, "run", now)
            thread(thread_id)["acquire_count"] += 1
            if owner is None:
                thread(thread_id)["wait_count"] += 1
                wait_samples[thread_id].append(0)
                owner = {
                    "thread_id": thread_id,
                    "start_ns": now,
                    "region": event.code_region,
                    "overlap_start": None,
                    "overlap_ns": 0,
                    "contenders": set(),
                }
            else:
                was_empty = not pending
                pending[thread_id] = {
                    "start_ns": now,
                    "region": event.code_region,
                    "was_contended": True,
                }
                owner["contenders"].add(thread_id)
                if was_empty:
                    owner["overlap_start"] = now
        elif event.event == "release":
            if owner is not None and owner["thread_id"] == thread_id:
                previous_owner = close_owner(now)
                grant_next(now, previous_owner)
            else:
                diagnose("unmatched_release", now, thread_id=thread_id)
        elif event.event == "thread_end":
            close_state(thread_id, now)
            if thread_id in pending:
                finish_wait(thread_id, now, canceled=True)
                if owner is not None and not pending:
                    accumulate_owner_overlap(now)
                diagnose("ended_while_waiting", now, thread_id=thread_id)
            if owner is not None and owner["thread_id"] == thread_id:
                previous_owner = close_owner(now)
                grant_next(now, previous_owner)

    # Right-censor open intervals at the last event. Do not invent an acquisition
    # handoff: any still-pending waiter remains a wait through the observation end.
    for thread_id, (state, start) in sorted(states.items()):
        duration = _duration(start, trace_end)
        metric = {"run": "run_ns", "runnable": "runnable_ns", "blocked": "blocked_ns"}[state]
        thread(thread_id)[metric] += duration
        add_interval(thread_id, state, start, trace_end)
        diagnose(f"incomplete_{state}", trace_end, thread_id=thread_id)
    if owner is not None:
        owner_id = owner["thread_id"]
        close_owner(trace_end)
        diagnose("incomplete_hold", trace_end, thread_id=owner_id)
    for thread_id in sorted(pending):
        finish_wait(thread_id, trace_end)
        diagnose("incomplete_wait", trace_end, thread_id=thread_id)

    observed_duration = _duration(trace_start, trace_end)
    for thread_id, record in threads.items():
        record["wait_samples_ns"] = sorted(wait_samples[thread_id])
        record["hold_samples_ns"] = sorted(hold_samples[thread_id])
        record["wait_p50_ns"] = _percentile(wait_samples[thread_id], 0.50)
        record["wait_p95_ns"] = _percentile(wait_samples[thread_id], 0.95)
        record["hold_p50_ns"] = _percentile(hold_samples[thread_id], 0.50)
        record["hold_p95_ns"] = _percentile(hold_samples[thread_id], 0.95)
        record["gil_acquisitions_per_second"] = (
            round(record["hold_count"] * 1_000_000_000 / observed_duration, 6)
            if observed_duration
            else None
        )
        record["regions"] = {name: values for name, values in sorted(regions[thread_id].items())}
        record["intervals"].sort(key=lambda item: (item["start_ns"], item["state"]))
        timelines[thread_id].sort(key=lambda item: (item["start_ns"], item["state"]))

    acquisition_count = sum(item["hold_count"] for item in threads.values())
    process = {
        "observed_duration_ns": observed_duration,
        "running_ns": sum(item["run_ns"] for item in threads.values()),
        "runnable_ns": sum(item["runnable_ns"] for item in threads.values()),
        "ownership_ns": sum(item["hold_ns"] for item in threads.values()),
        "gil_acquisition_count": acquisition_count,
        "gil_acquisitions_per_second": (
            round(acquisition_count * 1_000_000_000 / observed_duration, 6)
            if observed_duration
            else None
        ),
        "waiting_ns": sum(item["wait_ns"] for item in threads.values()),
        "blocking_ns": sum(item["blocked_ns"] for item in threads.values()),
        "overlap_ns_threads": sum(item["overlap_ns"] for item in threads.values()),
    }
    report = {
        "schema_version": 1,
        "window_start_ns": trace_start if events else None,
        "window_end_ns": trace_end if events else None,
        "process": process,
        "threads": {key: threads[key] for key in sorted(threads)},
        "timelines": {key: timelines[key] for key in sorted(timelines)},
        "diagnostics": diagnostics,
    }
    if dropped_diagnostics:
        report["diagnostics_dropped"] = dropped_diagnostics
    return report
