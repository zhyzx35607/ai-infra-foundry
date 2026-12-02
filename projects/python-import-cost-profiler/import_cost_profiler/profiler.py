"""Subprocess capture and importtime tree aggregation."""

from __future__ import annotations

import json
import os
import platform
import re
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path
from typing import Any

_RECORD = re.compile(r"^import time:(?P<indent> *)(?P<self>[0-9]+) \|\s*(?P<inclusive>[0-9]+) \| (?P<module>.+?)\s*$")
SCHEMA = "python-import-cost-profile/v1"
_METRICS_MARKER = "__IMPORT_COST_METRICS__="


def _instrumented_code(code: str) -> str:
    """Run user code with __import__ calls timed and classified in the child process."""
    return f'''\
import builtins as _ic_builtins, json as _ic_json, sys as _ic_sys, time as _ic_time
_ic_original = _ic_builtins.__import__
_ic_cache = {{"count": 0, "time_us": 0}}
_ic_first = {{"count": 0, "time_us": 0}}
def _ic_import(name, globals=None, locals=None, fromlist=(), level=0):
    _ic_cached = name in _ic_sys.modules
    _ic_started = _ic_time.perf_counter_ns()
    try:
        return _ic_original(name, globals, locals, fromlist, level)
    finally:
        _ic_elapsed = (_ic_time.perf_counter_ns() - _ic_started) // 1000
        _ic_stats = _ic_cache if _ic_cached else _ic_first
        _ic_stats["count"] += 1
        _ic_stats["time_us"] += _ic_elapsed
_ic_builtins.__import__ = _ic_import
try:
    exec(compile({code!r}, "<profiled-code>", "exec"), {{"__name__": "__main__"}})
finally:
    _ic_sys.stderr.write({_METRICS_MARKER!r} + _ic_json.dumps({{"cached_imports": _ic_cache, "first_imports": _ic_first}}) + "\\n")
'''


class ProfileError(ValueError):
    """Invalid capture or profile document."""


def aggregate(records: list[dict[str, Any]]) -> dict[str, Any]:
    """Attach each record to the closest preceding importer and calculate package totals."""
    stack: list[tuple[int, int, str]] = []
    modules: dict[str, dict[str, Any]] = {}
    for record in records:
        depth = int(record["depth"])
        while stack and (stack[-1][0] >= depth or stack[-1][1] < int(record["inclusive_us"])):
            stack.pop()
        parent = stack[-1][2] if stack else None
        name = record["module"]
        record["parent"] = parent
        record["children"] = []
        if parent in modules:
            modules[parent]["children"].append(name)
        modules[name] = record
        stack.append((depth, int(record["inclusive_us"]), name))
    # A module may occur more than once; retain its first tree node for attribution.
    by_module: dict[str, dict[str, Any]] = {}
    for record in records:
        by_module.setdefault(record["module"], record)
    package_stats: dict[str, dict[str, float | int]] = defaultdict(lambda: {"inclusive_us": 0, "self_us": 0, "count": 0})
    for record in records:
        parts = record["module"].split(".")
        packages = [".".join(parts[:i]) for i in range(1, len(parts) + 1)]
        for package in packages:
            stats = package_stats[package]
            stats["inclusive_us"] += record["self_us"]
            stats["self_us"] += record["self_us"]
            stats["count"] += 1
    return {"modules": list(by_module.values()), "packages": dict(sorted(package_stats.items()))}


def parse_importtime(stderr: str) -> list[dict[str, Any]]:
    records = []
    for line in stderr.splitlines():
        match = _RECORD.match(line)
        if not match:
            continue
        records.append({"module": match["module"].strip(), "self_us": int(match["self"]),
                        "inclusive_us": int(match["inclusive"]), "depth": len(match["indent"]) // 2})
    if not records:
        raise ProfileError("interpreter produced no parseable importtime records")
    return records


def capture(code: str, *, python: str = sys.executable, timeout: float = 10.0,
            extra_args: list[str] | None = None, cwd: str | None = None) -> dict[str, Any]:
    if not isinstance(code, str) or not code.strip():
        raise ProfileError("code must be a non-empty string")
    if timeout <= 0 or timeout > 300:
        raise ProfileError("timeout must be greater than 0 and at most 300 seconds")
    args = [python, "-X", "importtime", *(extra_args or []), "-c", _instrumented_code(code)]
    started = time.time()
    try:
        result = subprocess.run(args, cwd=cwd, env={**os.environ, "PYTHONUNBUFFERED": "1"},
                                capture_output=True, text=True, timeout=timeout, check=False)
    except subprocess.TimeoutExpired as exc:
        raise ProfileError(f"profile subprocess exceeded {timeout:g}s timeout") from exc
    except OSError as exc:
        raise ProfileError(f"could not start interpreter: {exc}") from exc
    if result.returncode:
        detail = result.stderr.strip().splitlines()[-1] if result.stderr.strip() else "unknown error"
        raise ProfileError(f"profile subprocess exited with status {result.returncode}: {detail}")
    metric_lines = [line[len(_METRICS_MARKER):] for line in result.stderr.splitlines()
                    if line.startswith(_METRICS_MARKER)]
    if len(metric_lines) != 1:
        raise ProfileError("profile subprocess produced no import metrics")
    try:
        metrics = json.loads(metric_lines[0])
    except json.JSONDecodeError as exc:
        raise ProfileError("profile subprocess produced malformed import metrics") from exc
    records = parse_importtime(result.stderr)
    tree = aggregate(records)
    return {"schema": SCHEMA, "metadata": {"python": sys.version, "executable": python,
            "platform": platform.platform(), "implementation": platform.python_implementation(),
            "invocation": args, "cwd": os.path.abspath(cwd or os.getcwd()), "duration_seconds": time.time() - started,
            "returncode": result.returncode}, **tree, **metrics}


def load_profile(path: str | Path) -> dict[str, Any]:
    try:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise ProfileError(f"cannot read profile: {exc}") from exc
    if not isinstance(data, dict) or data.get("schema") != SCHEMA:
        raise ProfileError("unsupported or malformed profile schema")
    if not isinstance(data.get("modules"), list) or not isinstance(data.get("metadata"), dict):
        raise ProfileError("profile requires metadata and modules")
    for row in data["modules"]:
        if (not isinstance(row, dict) or not isinstance(row.get("module"), str)
                or not isinstance(row.get("self_us"), int) or not isinstance(row.get("inclusive_us"), int)):
            raise ProfileError("malformed module record")
    return data


def diff(before: dict[str, Any], after: dict[str, Any], *, min_added_us: int = 0,
         regression_us: int = 1000, regression_percent: float = 10.0) -> dict[str, Any]:
    old = {row["module"]: row for row in before["modules"]}
    new = {row["module"]: row for row in after["modules"]}
    changes = []
    for name in sorted(old.keys() | new.keys()):
        a, b = old.get(name), new.get(name)
        if a is None:
            if b["self_us"] >= min_added_us:
                changes.append({"module": name, "classification": "added", "delta_us": b["self_us"]})
        elif b is None:
            changes.append({"module": name, "classification": "removed", "delta_us": -a["self_us"]})
        else:
            delta = b["self_us"] - a["self_us"]
            pct = delta * 100 / max(a["self_us"], 1)
            if delta >= regression_us and pct >= regression_percent:
                changes.append({"module": name, "classification": "regressed", "delta_us": delta, "percent": pct})
    rank = {"regressed": 0, "added": 1, "removed": 2}
    changes.sort(key=lambda row: (rank[row["classification"]], -abs(row["delta_us"]), row["module"]))
    return {"schema": "python-import-cost-diff/v1", "changes": changes,
            "thresholds": {"min_added_us": min_added_us, "regression_us": regression_us,
                           "regression_percent": regression_percent}}
