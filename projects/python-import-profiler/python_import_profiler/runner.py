"""Run isolated import samples and decode their bounded subprocess output."""

from __future__ import annotations

import ast
import json
import os
import selectors
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

from .audit import AUDIT_MARKER, audit_bootstrap
from .report import aggregate_samples, parse_importtime

SCHEMA = "python-import-profiler/v1"
RESULT_MARKER = "__PYTHON_IMPORT_PROFILER_RESULT__="
IMPORT_START_MARKER = "__PYTHON_IMPORT_PROFILER_IMPORT_START__"
IMPORT_END_MARKER = "__PYTHON_IMPORT_PROFILER_IMPORT_END__"
MAX_OUTPUT_BYTES = 6 * 1024 * 1024
MAX_MODULES = 500
MAX_REPEATS = 20
MAX_TIMEOUT_SECONDS = 300.0
MAX_RUNS = 1000


class ProfileError(ValueError):
    """Invalid profiler input or configuration."""


class _BoundedCapture:
    """Retain the beginning and end of a stream while continuing to drain it."""

    def __init__(self, limit: int = MAX_OUTPUT_BYTES) -> None:
        self._head_limit = limit * 2 // 3
        self._tail_limit = limit - self._head_limit
        self._head = bytearray()
        self._tail = bytearray()
        self.truncated = False

    def append(self, value: bytes) -> None:
        remaining = value
        if len(self._head) < self._head_limit:
            size = self._head_limit - len(self._head)
            self._head.extend(remaining[:size])
            remaining = remaining[size:]
        if not remaining:
            return
        self.truncated = True
        self._tail.extend(remaining)
        if len(self._tail) > self._tail_limit:
            del self._tail[: len(self._tail) - self._tail_limit]

    def text(self) -> str:
        if not self.truncated:
            value = bytes(self._head)
        else:
            value = bytes(self._head) + b"\n[profiler output truncated]\n" + bytes(self._tail)
        return value.decode("utf-8", "replace")


def _environment() -> dict[str, str]:
    allowed = {
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
    }
    env = {key: value for key, value in os.environ.items() if key.upper() in allowed}
    env.update({"PYTHONHASHSEED": "0", "PYTHONDONTWRITEBYTECODE": "1"})
    return env


def _probe_interpreter(python: str) -> tuple[dict[str, Any] | None, str | None]:
    code = """\
import json
import platform
import sys
import sysconfig

paths = sysconfig.get_paths()
site_paths = list(dict.fromkeys(
    path for path in (paths.get("purelib"), paths.get("platlib")) if path
))
print(json.dumps({
    "site_paths": site_paths,
    "version": sys.version,
    "implementation": sys.implementation.name,
    "platform": platform.platform(),
    "platform_id": sys.platform,
    "machine": platform.machine(),
}))
"""
    try:
        result = subprocess.run(
            [python, "-S", "-c", code],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=5.0,
            check=False,
            env=_environment(),
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        return None, f"{type(exc).__name__}: {exc}"
    if result.returncode != 0:
        return None, f"interpreter probe exited with status {result.returncode}"
    try:
        info = json.loads(result.stdout)
    except json.JSONDecodeError:
        return None, "interpreter probe returned malformed data"
    if (
        not isinstance(info, dict)
        or not isinstance(info.get("site_paths"), list)
        or not all(isinstance(path, str) for path in info["site_paths"])
        or not all(
            isinstance(info.get(key), str)
            for key in ("version", "implementation", "platform", "platform_id", "machine")
        )
    ):
        return None, "interpreter probe returned malformed metadata"
    return info, None


def discover_modules(root: str | Path, *, limit: int = 200) -> tuple[list[str], list[str]]:
    """Discover importable modules under a project root and return its search paths."""
    if isinstance(limit, bool) or not isinstance(limit, int) or not 1 <= limit <= MAX_MODULES:
        raise ProfileError(f"project module limit must be between 1 and {MAX_MODULES}")
    path = Path(root).expanduser().resolve()
    if not path.is_dir():
        raise ProfileError(f"project root is not a directory: {path}")
    source_root = path / "src" if (path / "src").is_dir() else path
    excluded = {
        ".git", ".hg", ".svn", ".tox", ".venv", "venv", "env", "build", "dist",
        "__pycache__", "node_modules", ".mypy_cache", ".pytest_cache", "tests", "test", "docs",
    }
    discovered: set[str] = set()
    visited_files = 0
    for current, directories, files in os.walk(source_root):
        directories[:] = sorted(
            name for name in directories
            if not name.startswith(".") and name not in excluded
        )
        relative_dir = Path(current).relative_to(source_root)
        for filename in sorted(files):
            if not filename.endswith(".py") or filename.startswith("."):
                continue
            visited_files += 1
            if visited_files > 20_000:
                raise ProfileError("project root exceeds the 20000 Python-file scan limit")
            parts = list(relative_dir.parts)
            stem = Path(filename).stem
            if stem != "__init__":
                parts.append(stem)
            if not parts or not all(part.isidentifier() for part in parts):
                continue
            discovered.add(".".join(parts))
            if len(discovered) > limit:
                raise ProfileError(f"project root contains more than the {limit} module limit")
    modules = sorted(discovered)
    if not modules:
        raise ProfileError(f"no importable Python modules found under {path}")
    return modules, [str(source_root)]


def _bootstrap(
    target: str,
    search_paths: list[str],
    site_paths: list[str],
    audit_limit: int,
) -> str:
    audit_source = audit_bootstrap(audit_limit) if audit_limit else ""
    return f'''\
import builtins as _pip_builtins
import sys as _pip_sys
import time as _pip_time

_pip_paths = {search_paths!r} + {site_paths!r}
_pip_sys.path[:] = _pip_paths + [item for item in _pip_sys.path if item and item not in _pip_paths]
_pip_original_import = _pip_builtins.__import__
_pip_import_calls = {{}}

def _pip_resolve_name(name, globals_dict, level):
    if not level:
        return name or "<empty>"
    package = globals_dict.get("__package__") if globals_dict else None
    if not package:
        return name or "<relative>"
    parts = package.split(".")
    if level > len(parts):
        return name or "<relative>"
    base = parts[: len(parts) - level + 1]
    return ".".join(base + ([name] if name else [])) or package

def _pip_timed_import(name, globals=None, locals=None, fromlist=(), level=0):
    module_name = _pip_resolve_name(name, globals, level)
    cached = module_name in _pip_sys.modules
    started = _pip_time.perf_counter_ns()
    try:
        return _pip_original_import(name, globals, locals, fromlist, level)
    finally:
        elapsed_us = (_pip_time.perf_counter_ns() - started) // 1000
        row = _pip_import_calls.setdefault(module_name, {{
            "cold_calls": 0, "cached_calls": 0, "cold_time_us": 0, "cached_time_us": 0,
        }})
        kind = "cached" if cached else "cold"
        row[kind + "_calls"] += 1
        row[kind + "_time_us"] += elapsed_us

_pip_builtins.__import__ = _pip_timed_import
{audit_source}
_pip_sys.stderr.write({IMPORT_START_MARKER!r} + "\\n")
_pip_sys.stderr.flush()
_pip_target_started = _pip_time.perf_counter_ns()
_pip_status = "ok"
_pip_error = None
_pip_target = {target!r}
try:
    _pip_builtins.__import__(_pip_target)
except BaseException as _pip_exc:
    _pip_status = "import_error"
    _pip_error = {{"type": type(_pip_exc).__name__, "message": str(_pip_exc)[:2048]}}
_pip_target_elapsed = (_pip_time.perf_counter_ns() - _pip_target_started) // 1000
_pip_sys.stderr.write({IMPORT_END_MARKER!r} + "\\n")
_pip_sys.stderr.flush()
_pip_payload = {{
    "status": _pip_status,
    "error": _pip_error,
    "target_elapsed_us": _pip_target_elapsed,
    "import_calls": [{{"module": name, **_pip_import_calls[name]}} for name in sorted(_pip_import_calls)],
}}
if {bool(audit_limit)!r}:
    _pip_payload["audit"] = _pip_audit_result
else:
    _pip_payload["audit"] = {{"events": [], "omitted": 0, "limit": 0}}
_pip_sys.stderr.write({RESULT_MARKER!r} + repr(_pip_payload) + "\\n")
_pip_sys.stderr.flush()
'''


def _terminate(process: subprocess.Popen[bytes]) -> None:
    try:
        if os.name == "posix":
            os.killpg(process.pid, signal.SIGKILL)
        else:
            process.kill()
    except (OSError, ProcessLookupError):
        pass


def _run_bounded(args: list[str], *, cwd: str, timeout: float) -> dict[str, Any]:
    started = time.monotonic()
    try:
        process = subprocess.Popen(
            args,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=cwd,
            env=_environment(),
            bufsize=0,
            start_new_session=(os.name == "posix"),
        )
    except OSError as exc:
        return {
            "status": "start_error",
            "duration_us": int((time.monotonic() - started) * 1_000_000),
            "returncode": None,
            "error": {"type": type(exc).__name__, "message": str(exc)[:2048]},
            "stdout": "",
            "stderr": "",
            "output_truncated": False,
        }

    assert process.stdout is not None and process.stderr is not None
    selector = selectors.DefaultSelector()
    streams = {
        process.stdout: _BoundedCapture(),
        process.stderr: _BoundedCapture(),
    }
    for stream in streams:
        selector.register(stream, selectors.EVENT_READ)
    deadline = started + timeout
    stop_deadline: float | None = None
    timed_out = False
    while selector.get_map():
        now = time.monotonic()
        if not timed_out and now >= deadline:
            timed_out = True
            _terminate(process)
            stop_deadline = now + 2.0
        elif timed_out and stop_deadline is not None and now >= stop_deadline:
            for key in list(selector.get_map().values()):
                selector.unregister(key.fileobj)
                key.fileobj.close()
            break
        wait = 0.05 if timed_out else max(0.0, min(0.05, deadline - now))
        for key, _ in selector.select(wait):
            stream = key.fileobj
            try:
                chunk = os.read(stream.fileno(), 65_536)
            except OSError:
                chunk = b""
            if chunk:
                streams[stream].append(chunk)
            else:
                selector.unregister(stream)
                stream.close()
    selector.close()
    if timed_out:
        _terminate(process)
    try:
        returncode = process.wait(timeout=1.0)
    except subprocess.TimeoutExpired:
        _terminate(process)
        process.wait()
        returncode = process.returncode
    return {
        "status": "timeout" if timed_out else "finished",
        "duration_us": int((time.monotonic() - started) * 1_000_000),
        "returncode": returncode,
        "stdout": streams[process.stdout].text(),
        "stderr": streams[process.stderr].text(),
        "output_truncated": any(item.truncated for item in streams.values()),
    }


def _extract_payload(stderr: str) -> tuple[dict[str, Any] | None, str]:
    payload_line = None
    import_output: list[str] = []
    recording_imports = False
    for line in stderr.splitlines():
        if line.startswith(RESULT_MARKER):
            payload_line = line[len(RESULT_MARKER):]
        elif line == IMPORT_START_MARKER:
            recording_imports = True
        elif line == IMPORT_END_MARKER:
            recording_imports = False
        elif recording_imports and not line.startswith(AUDIT_MARKER):
            import_output.append(line)
    if payload_line is None:
        return None, "\n".join(import_output)
    try:
        payload = ast.literal_eval(payload_line)
    except (ValueError, SyntaxError):
        return None, "\n".join(import_output)
    if not isinstance(payload, dict):
        return None, "\n".join(import_output)
    return payload, "\n".join(import_output)


def _audit_events(stderr: str, enabled: bool, limit: int) -> dict[str, Any]:
    events: list[dict[str, Any]] = []
    for line in stderr.splitlines():
        if not line.startswith(AUDIT_MARKER):
            continue
        try:
            value = ast.literal_eval(line[len(AUDIT_MARKER):])
        except (ValueError, SyntaxError):
            continue
        if isinstance(value, dict):
            events.append(value)
    return {"enabled": enabled, "events": events, "omitted": 0, "limit": limit}


def _sample(
    target: str,
    repeat: int,
    *,
    python: str,
    search_paths: list[str],
    site_paths: list[str],
    cwd: str,
    timeout: float,
    audit_limit: int,
) -> dict[str, Any]:
    command = [
        python,
        "-S",
        "-X",
        "importtime",
        "-c",
        _bootstrap(target, search_paths, site_paths, audit_limit),
    ]
    result = _run_bounded(command, cwd=cwd, timeout=timeout)
    payload, import_output = _extract_payload(result["stderr"])
    records = parse_importtime(import_output)
    sample: dict[str, Any] = {
        "target": target,
        "repeat": repeat,
        "status": result["status"],
        "duration_us": result["duration_us"],
        "returncode": result["returncode"],
        "output_truncated": result["output_truncated"],
        "modules": records,
        "import_calls": [],
        "audit": _audit_events(result["stderr"], audit_limit > 0, audit_limit),
    }
    if result["status"] == "timeout":
        sample["error"] = {"type": "TimeoutExpired", "message": f"subprocess exceeded {timeout:g}s timeout"}
        if audit_limit:
            sample["audit"]["omitted"] = None
    elif result["status"] == "start_error":
        sample["error"] = result["error"]
    elif payload is None:
        sample["status"] = "subprocess_error" if result["returncode"] else "protocol_error"
        if audit_limit:
            sample["audit"]["omitted"] = None
        sample["error"] = {
            "type": "SubprocessFailure" if result["returncode"] else "ProtocolError",
            "message": (
                f"child exited with status {result['returncode']} before returning a result"
                if result["returncode"]
                else "child returned no valid result payload"
            ),
        }
    else:
        sample["import_calls"] = payload.get("import_calls", [])
        sample["target_elapsed_us"] = payload.get("target_elapsed_us", 0)
        audit = payload.get("audit")
        if isinstance(audit, dict):
            sample["audit"]["omitted"] = audit.get("omitted", 0)
            sample["audit"]["limit"] = audit.get("limit", audit_limit)
        if payload.get("status") == "import_error":
            sample["status"] = "import_error"
            sample["error"] = payload.get("error") or {"type": "ImportError", "message": "unknown import error"}
        elif payload.get("status") != "ok":
            sample["status"] = "protocol_error"
            sample["error"] = {"type": "ProtocolError", "message": "child returned an unknown status"}
        if result["returncode"] != 0:
            module_error = sample.get("error")
            sample["status"] = "subprocess_error"
            sample["error"] = {
                "type": "SubprocessFailure",
                "message": f"child exited with status {result['returncode']} after emitting its result",
            }
            if module_error:
                sample["module_error"] = module_error
    return sample


def profile(
    modules: list[str],
    *,
    search_paths: list[str] | None = None,
    repeats: int = 3,
    timeout: float = 10.0,
    python: str = sys.executable,
    audit_limit: int = 0,
    source_kind: str = "modules",
    source_root: str | None = None,
) -> dict[str, Any]:
    """Profile each requested module in fresh subprocesses and aggregate samples."""
    if isinstance(repeats, bool) or not isinstance(repeats, int) or not 1 <= repeats <= MAX_REPEATS:
        raise ProfileError(f"repeats must be an integer between 1 and {MAX_REPEATS}")
    if isinstance(timeout, bool) or not 0 < timeout <= MAX_TIMEOUT_SECONDS:
        raise ProfileError(f"timeout must be greater than 0 and at most {MAX_TIMEOUT_SECONDS:g} seconds")
    if isinstance(audit_limit, bool) or not isinstance(audit_limit, int) or not 0 <= audit_limit <= 10:
        raise ProfileError("audit limit must be an integer between 0 and 10")
    if not isinstance(modules, list) or not modules:
        raise ProfileError("at least one module is required")
    if len(modules) > MAX_MODULES:
        raise ProfileError(f"module list exceeds the {MAX_MODULES} module limit")
    if len(modules) * repeats > MAX_RUNS:
        raise ProfileError(f"module and repeat combination exceeds the {MAX_RUNS} subprocess limit")
    for name in modules:
        if not isinstance(name, str) or not name or not all(part.isidentifier() for part in name.split(".")):
            raise ProfileError(f"invalid Python module name: {name!r}")
    normalized_modules = sorted(set(modules))
    if len(normalized_modules) > MAX_MODULES:
        raise ProfileError(f"module list exceeds the {MAX_MODULES} module limit")
    paths: list[str] = []
    seen_paths: set[str] = set()
    for item in search_paths or []:
        path = str(Path(item).expanduser().resolve())
        if path not in seen_paths:
            seen_paths.add(path)
            paths.append(path)
    for path in paths:
        if not Path(path).is_dir():
            raise ProfileError(f"import search path is not a directory: {path}")
    interpreter_info, probe_error = _probe_interpreter(python)
    site_paths = interpreter_info["site_paths"] if interpreter_info else []
    cwd = os.path.abspath(os.getcwd())
    samples = [
        _sample(
            target,
            repeat,
            python=python,
            search_paths=paths,
            site_paths=site_paths,
            cwd=cwd,
            timeout=timeout,
            audit_limit=audit_limit,
        )
        for target in normalized_modules
        for repeat in range(1, repeats + 1)
    ]
    aggregate = aggregate_samples(samples)
    metadata = {
        "python": interpreter_info["version"] if interpreter_info else None,
        "executable": python,
        "implementation": interpreter_info["implementation"] if interpreter_info else None,
        "platform": interpreter_info["platform"] if interpreter_info else None,
        "platform_id": interpreter_info["platform_id"] if interpreter_info else None,
        "machine": interpreter_info["machine"] if interpreter_info else None,
        "cwd": cwd,
        "source_kind": source_kind,
        "source_root": str(Path(source_root).expanduser().resolve()) if source_root else None,
        "search_paths": paths,
        "system_site_paths": site_paths,
        "isolation": {
            "environment": "allowlisted",
            "interpreter_flags": ["-S", "-X importtime"],
            "hash_seed": 0,
            "user_site": "disabled",
            "site_customization": "disabled",
            "bytecode_writes": "disabled",
        },
        "repeats": repeats,
        "timeout_seconds": timeout,
        "audit_limit": audit_limit,
        "audit_enabled": audit_limit > 0,
        "audit_overhead": "enabled" if audit_limit > 0 else "disabled",
        "import_call_timing": "inclusive __import__ call durations with profiler wrapper overhead",
        "timing_unit": "microseconds",
        "timing_source": "CPython -X importtime",
        "interpreter_probe_error": probe_error,
    }
    return {
        "schema": SCHEMA,
        "metadata": metadata,
        "targets": normalized_modules,
        "samples": samples,
        **aggregate,
    }
