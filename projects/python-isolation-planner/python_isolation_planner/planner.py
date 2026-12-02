"""Validate task requirements and describe a subprocess launch without executing it."""

from __future__ import annotations

import os
import platform
import re
from collections.abc import Mapping
from dataclasses import dataclass
from enum import Enum
from pathlib import PurePath
from typing import Any


class PolicyError(ValueError):
    """Invalid or contradictory policy input."""


class ControlStatus(str, Enum):
    ENFORCEABLE = "enforceable"
    ADVISORY = "advisory"
    UNSUPPORTED = "unsupported"


@dataclass(frozen=True)
class PlatformCapabilities:
    os_name: str
    supports_rlimit: bool = False
    supports_job_objects: bool = False
    supports_namespaces: bool = False
    supports_seccomp: bool = False

    @classmethod
    def from_mapping(cls, value: Mapping[str, Any]) -> PlatformCapabilities:
        allowed = {"os_name", "supports_rlimit", "supports_job_objects", "supports_namespaces", "supports_seccomp"}
        if set(value) - allowed:
            raise PolicyError("unknown platform capability fields")
        os_name = value.get("os_name")
        if not isinstance(os_name, str) or not os_name:
            raise PolicyError("platform.os_name must be a non-empty string")
        flags = {key: value.get(key, False) for key in allowed - {"os_name"}}
        if any(type(flag) is not bool for flag in flags.values()):
            raise PolicyError("platform capability flags must be booleans")
        return cls(os_name=os_name, **flags)


def detect_platform() -> PlatformCapabilities:
    """Report available mechanisms; detection does not claim they are configured."""
    name = platform.system().lower()
    return PlatformCapabilities(
        os_name=name,
        supports_rlimit=name == "linux" or name == "darwin",
        supports_job_objects=name == "windows",
        supports_namespaces=name == "linux" and os.path.exists("/proc/self/ns"),
        supports_seccomp=name == "linux" and os.path.exists("/proc/sys/kernel/seccomp"),
    )


_ENV_NAME = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")


def _path(value: Any, field: str) -> str:
    if not isinstance(value, str) or not value or "\x00" in value:
        raise PolicyError(f"{field} must be a non-empty path without NUL")
    path = PurePath(value)
    if not path.is_absolute() or ".." in path.parts:
        raise PolicyError(f"{field} must be absolute and cannot traverse with '..'")
    return str(path)


def _positive_number(value: Any, field: str, *, integer: bool = False) -> int | float:
    valid_type = type(value) is int if integer else type(value) in (int, float)
    if not valid_type or value <= 0:
        raise PolicyError(f"{field} must be a positive {'integer' if integer else 'number'}")
    return value


def _validate_task(task: Mapping[str, Any]) -> dict[str, Any]:
    if not isinstance(task, Mapping):
        raise PolicyError("task must be an object")
    if set(task) - {"command", "working_directory", "read_paths", "write_paths", "environment", "limits"}:
        raise PolicyError("unknown task fields")
    command = task.get("command")
    if not isinstance(command, list) or not command or any(not isinstance(x, str) or not x or "\x00" in x for x in command):
        raise PolicyError("command must be a non-empty array of non-empty strings")
    cwd = _path(task.get("working_directory"), "working_directory")
    paths: dict[str, list[str]] = {}
    for field in ("read_paths", "write_paths"):
        entries = task.get(field, [])
        if not isinstance(entries, list):
            raise PolicyError(f"{field} must be an array")
        normalized = [_path(item, field) for item in entries]
        if len(set(normalized)) != len(normalized):
            raise PolicyError(f"{field} contains duplicate paths")
        paths[field] = sorted(normalized)
    env = task.get("environment", {})
    if not isinstance(env, Mapping):
        raise PolicyError("environment must be an object")
    clean_env: dict[str, str] = {}
    for key, value in env.items():
        if not isinstance(key, str) or not _ENV_NAME.fullmatch(key):
            raise PolicyError("environment contains an invalid variable name")
        if not isinstance(value, str) or "\x00" in value:
            raise PolicyError(f"environment value for {key} must be a NUL-free string")
        clean_env[key] = value
    limits = task.get("limits", {})
    if not isinstance(limits, Mapping) or set(limits) - {"timeout_seconds", "memory_bytes", "cpu_seconds", "process_count"}:
        raise PolicyError("limits must contain only timeout_seconds, memory_bytes, cpu_seconds, process_count")
    clean_limits: dict[str, int | float] = {}
    for key, value in limits.items():
        clean_limits[key] = _positive_number(value, f"limits.{key}", integer=key != "timeout_seconds")
    return {"command": list(command), "working_directory": cwd, **paths,
            "environment": dict(sorted(clean_env.items())), "limits": dict(sorted(clean_limits.items()))}


def plan(task: Mapping[str, Any], capabilities: PlatformCapabilities | Mapping[str, Any] | None = None) -> dict[str, Any]:
    """Return a deterministic launch description. This function never starts a process."""
    clean = _validate_task(task)
    caps = detect_platform() if capabilities is None else (
        capabilities if isinstance(capabilities, PlatformCapabilities) else PlatformCapabilities.from_mapping(capabilities)
    )
    controls: dict[str, dict[str, str]] = {
        "environment_allowlist": {"status": ControlStatus.ENFORCEABLE.value, "detail": "Launch environment is replaced with the declared variables."},
        "timeout": {"status": ControlStatus.ENFORCEABLE.value, "detail": "Runtime must supervise and terminate the child at the deadline."},
        "filesystem_read_write_boundary": {"status": ControlStatus.UNSUPPORTED.value, "detail": "Path declarations describe intent; this planner does not mount, sandbox, or restrict filesystem access."},
        "memory_limit": {"status": (ControlStatus.ADVISORY if caps.supports_rlimit or caps.supports_job_objects else ControlStatus.UNSUPPORTED).value,
                          "detail": "A compatible launcher must configure an OS resource controller; this plan does not apply it."},
        "cpu_limit": {"status": (ControlStatus.ADVISORY if caps.supports_rlimit or caps.supports_job_objects else ControlStatus.UNSUPPORTED).value,
                      "detail": "A compatible launcher must configure an OS resource controller; this plan does not apply it."},
        "process_count_limit": {"status": (ControlStatus.ADVISORY if caps.supports_rlimit or caps.supports_job_objects else ControlStatus.UNSUPPORTED).value,
                                "detail": "A compatible launcher must configure an OS resource controller; this plan does not apply it."},
        "kernel_isolation": {"status": ControlStatus.UNSUPPORTED.value, "detail": "No namespace, seccomp, or job-object policy is installed by this planner."},
    }
    # No requested limit means no control requirement to negotiate.
    requested = clean["limits"]
    gaps = [name for name, key in (("memory_limit", "memory_bytes"), ("cpu_limit", "cpu_seconds"), ("process_count_limit", "process_count")) if key in requested and controls[name]["status"] != ControlStatus.ENFORCEABLE.value]
    return {
        "schema_version": 1,
        "platform": {"os_name": caps.os_name, "capabilities": {
            "rlimit": caps.supports_rlimit, "job_objects": caps.supports_job_objects,
            "namespaces": caps.supports_namespaces, "seccomp": caps.supports_seccomp}},
        "launch": {"argv": clean["command"], "cwd": clean["working_directory"],
                   "environment": clean["environment"], "environment_mode": "replace",
                   "filesystem": {"read_paths": clean["read_paths"], "write_paths": clean["write_paths"]},
                   "limits": clean["limits"]},
        "controls": controls,
        "gaps": gaps,
        "execution_performed": False,
    }
