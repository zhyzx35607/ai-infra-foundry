"""Deterministic lifecycle traces for demos and verification."""

from __future__ import annotations

import json
from typing import TextIO

VERSION = 1


def trace(scenario: str) -> list[dict[str, object]]:
    if scenario == "clean":
        return [
            {"version": VERSION, "type": "create", "task": "service"},
            {"version": VERSION, "type": "create", "task": "worker", "parent": "service"},
            {"version": VERSION, "type": "await", "task": "service", "target": "worker", "site": "service.py:42"},
            {"version": VERSION, "type": "complete", "task": "worker"},
            {"version": VERSION, "type": "complete", "task": "service"},
            {"version": VERSION, "type": "shutdown", "phase": "complete"},
        ]
    if scenario == "leak":
        return [
            {"version": VERSION, "type": "create", "task": "service"},
            {"version": VERSION, "type": "create", "task": "detached", "parent": "service", "name": "refresh-cache"},
            {"version": VERSION, "type": "shutdown", "phase": "waiting_for_tasks"},
        ]
    if scenario == "cancellation":
        return [
            {"version": VERSION, "type": "create", "task": "service"},
            {"version": VERSION, "type": "create", "task": "stubborn", "parent": "service", "name": "flush-buffer"},
            {"version": VERSION, "type": "await", "task": "service", "target": "stubborn", "site": "worker.py:88"},
            {"version": VERSION, "type": "cancel", "task": "stubborn", "site": "shutdown.py:21"},
            {"version": VERSION, "type": "shutdown", "phase": "cancelling_tasks"},
        ]
    if scenario == "exception":
        return [
            {"version": VERSION, "type": "create", "task": "service"},
            {"version": VERSION, "type": "create", "task": "background", "parent": "service"},
            {"version": VERSION, "type": "exception", "task": "background", "message": "connection reset"},
            {"version": VERSION, "type": "shutdown", "phase": "closing"},
        ]
    raise ValueError(f"unknown scenario {scenario!r}")


def write_trace(scenario: str, stream: TextIO) -> None:
    stream.writelines(json.dumps(event, sort_keys=True, separators=(",", ":")) + "\n" for event in trace(scenario))
