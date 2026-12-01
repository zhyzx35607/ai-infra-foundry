"""Bounded-memory, explicit-order asyncio lifecycle trace analyzer."""

from __future__ import annotations

import json
from collections.abc import Iterable
from dataclasses import dataclass, field
from typing import IO, Any

SCHEMA_VERSION = 1
EVENT_TYPES = {"create", "await", "cancel", "complete", "exception", "observe"}


class AnalysisError(ValueError):
    """Malformed, oversized, or inconsistent trace input."""


@dataclass
class Task:
    task_id: str
    created_at: int
    parent: str | None = None
    name: str | None = None
    state: str = "running"
    await_site: str | None = None
    awaited_by: set[str] = field(default_factory=set)
    children: set[str] = field(default_factory=set)
    cancel_at: int | None = None
    cancel_site: str | None = None
    exception: str | None = None
    exception_observed: bool = False
    completed_at: int | None = None


class Analyzer:
    """Consumes events in sequence and retains one compact record per task."""

    def __init__(self, *, max_events: int = 1_000_000, max_line_bytes: int = 1_048_576):
        if max_events < 1 or max_line_bytes < 1:
            raise ValueError("limits must be positive")
        self.max_events = max_events
        self.max_line_bytes = max_line_bytes
        self.tasks: dict[str, Task] = {}
        self.shutdown_phase: str | None = None
        self._sequence = 0

    def feed(self, event: dict[str, Any]) -> None:
        self._sequence += 1
        if self._sequence > self.max_events:
            raise AnalysisError(f"trace exceeds max_events={self.max_events}")
        if event.get("version") != SCHEMA_VERSION:
            raise AnalysisError(f"event version must be {SCHEMA_VERSION}")
        kind = event.get("type")
        if kind not in EVENT_TYPES | {"shutdown"}:
            raise AnalysisError(f"unsupported event type {kind!r}")
        if kind == "shutdown":
            phase = event.get("phase")
            if not isinstance(phase, str) or not phase:
                raise AnalysisError("shutdown event requires a non-empty phase")
            self.shutdown_phase = phase
            return
        task_id = event.get("task")
        if not isinstance(task_id, str) or not task_id:
            raise AnalysisError("event requires a non-empty task")
        if kind == "create":
            if task_id in self.tasks:
                raise AnalysisError(f"task {task_id!r} created more than once")
            parent = event.get("parent")
            if parent is not None and parent not in self.tasks:
                raise AnalysisError(f"parent task {parent!r} must be created first")
            task = Task(task_id, self._sequence, parent, _optional_string(event, "name"))
            self.tasks[task_id] = task
            if parent:
                self.tasks[parent].children.add(task_id)
            return
        if task_id not in self.tasks:
            raise AnalysisError(f"event references unknown task {task_id!r}")
        task = self.tasks[task_id]
        if kind == "observe":
            target = event.get("target", task_id)
            if not isinstance(target, str) or target not in self.tasks:
                raise AnalysisError("observe event references unknown task")
            observed = self.tasks[target]
            if observed.state != "failed":
                raise AnalysisError(f"cannot observe exception for non-failed task {target!r}")
            observed.exception_observed = True
            return
        if task.state != "running":
            raise AnalysisError(f"event {kind!r} follows terminal state for task {task_id!r}")
        if kind == "await":
            target = event.get("target")
            if not isinstance(target, str) or target not in self.tasks:
                raise AnalysisError("await event requires an existing target task")
            if target == task_id:
                raise AnalysisError("task cannot await itself")
            site = _optional_string(event, "site")
            task.await_site = site
            self.tasks[target].awaited_by.add(task_id)
        elif kind == "cancel":
            task.cancel_at = self._sequence
            task.cancel_site = _optional_string(event, "site")
        elif kind == "exception":
            message = event.get("message", "exception")
            if not isinstance(message, str):
                raise AnalysisError("exception message must be a string")
            task.exception = message
            task.state = "failed"
            task.completed_at = self._sequence
        elif kind == "complete":
            task.state = "completed"
            task.completed_at = self._sequence
    def report(self) -> dict[str, Any]:
        diagnostics: list[dict[str, Any]] = []
        for task in self.tasks.values():
            ancestry = self._ancestry(task.task_id)
            evidence: list[str] = []
            kind: str | None = None
            if task.state == "failed" and not task.exception_observed:
                kind = "unobserved_exception"
                evidence.append("task failed without a later exception observation")
            elif task.state == "running" and task.cancel_at is not None:
                kind = "cancellation_resistant"
                evidence.append("task remained running after cancellation request")
            elif task.state == "running" and not task.awaited_by:
                kind = "orphaned_task"
                evidence.append("task is still running and no task awaits it")
            if kind:
                diagnostics.append({
                    "kind": kind,
                    "task": task.task_id,
                    "name": task.name,
                    "ancestry": ancestry,
                    "last_await_site": task.await_site,
                    "cancel_site": task.cancel_site,
                    "shutdown_phase": self.shutdown_phase,
                    "confidence": "high" if kind != "orphaned_task" or self.shutdown_phase else "medium",
                    "evidence": evidence,
                    "exception": task.exception,
                })
        diagnostics.sort(key=lambda item: (item["task"], item["kind"]))
        return {
            "version": SCHEMA_VERSION,
            "events": self._sequence,
            "tasks": len(self.tasks),
            "shutdown_phase": self.shutdown_phase,
            "diagnostics": diagnostics,
            "summary": _summary(diagnostics),
        }

    def _ancestry(self, task_id: str) -> list[str]:
        lineage: list[str] = []
        current = self.tasks[task_id]
        while current.parent is not None:
            lineage.append(current.parent)
            current = self.tasks[current.parent]
        return list(reversed(lineage))


def _optional_string(event: dict[str, Any], key: str) -> str | None:
    value = event.get(key)
    if value is not None and not isinstance(value, str):
        raise AnalysisError(f"{key} must be a string")
    return value


def _summary(diagnostics: list[dict[str, Any]]) -> dict[str, int]:
    counts = {kind: 0 for kind in ("orphaned_task", "unobserved_exception", "cancellation_resistant")}
    for item in diagnostics:
        counts[item["kind"]] += 1
    return counts


def analyze_events(events: Iterable[dict[str, Any]], *, max_events: int = 1_000_000) -> dict[str, Any]:
    analyzer = Analyzer(max_events=max_events)
    for event in events:
        analyzer.feed(event)
    return analyzer.report()


def analyze_jsonl(stream: IO[str], *, max_events: int = 1_000_000,
                  max_line_bytes: int = 1_048_576) -> dict[str, Any]:
    analyzer = Analyzer(max_events=max_events, max_line_bytes=max_line_bytes)
    for line_number, line in enumerate(stream, start=1):
        if len(line.encode("utf-8")) > max_line_bytes:
            raise AnalysisError(f"line {line_number} exceeds max_line_bytes={max_line_bytes}")
        if not line.strip():
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError as exc:
            raise AnalysisError(f"invalid JSON on line {line_number}: {exc.msg}") from exc
        if not isinstance(event, dict):
            raise AnalysisError(f"line {line_number} must contain a JSON object")
        analyzer.feed(event)
    return analyzer.report()
