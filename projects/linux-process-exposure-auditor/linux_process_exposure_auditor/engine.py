"""Schema validation and deterministic exposure rules for process snapshots."""

from __future__ import annotations

from typing import Any

SCHEMA_VERSION = "linux-process-exposure/v1"
NAMESPACES = ("user", "pid", "mount", "network", "ipc", "uts", "cgroup", "time")
CAPABILITIES = {
    "CAP_CHOWN", "CAP_DAC_OVERRIDE", "CAP_DAC_READ_SEARCH", "CAP_FOWNER", "CAP_FSETID",
    "CAP_KILL", "CAP_SETGID", "CAP_SETUID", "CAP_SETPCAP", "CAP_LINUX_IMMUTABLE",
    "CAP_NET_BIND_SERVICE", "CAP_NET_BROADCAST", "CAP_NET_ADMIN", "CAP_NET_RAW", "CAP_IPC_LOCK",
    "CAP_IPC_OWNER", "CAP_SYS_MODULE", "CAP_SYS_RAWIO", "CAP_SYS_CHROOT", "CAP_SYS_PTRACE",
    "CAP_SYS_PACCT", "CAP_SYS_ADMIN", "CAP_SYS_BOOT", "CAP_SYS_NICE", "CAP_SYS_RESOURCE",
    "CAP_SYS_TIME", "CAP_SYS_TTY_CONFIG", "CAP_MKNOD", "CAP_LEASE", "CAP_AUDIT_WRITE",
    "CAP_AUDIT_CONTROL", "CAP_SETFCAP", "CAP_MAC_OVERRIDE", "CAP_MAC_ADMIN", "CAP_SYSLOG",
    "CAP_WAKE_ALARM", "CAP_BLOCK_SUSPEND", "CAP_AUDIT_READ", "CAP_PERFMON", "CAP_BPF",
    "CAP_CHECKPOINT_RESTORE",
}
SETS = ("permitted", "effective", "inheritable", "bounding", "ambient")


def _object(value: Any, path: str, allowed: set[str], required: set[str] = frozenset()) -> dict:
    if not isinstance(value, dict):
        raise TypeError(f"{path} must be an object")
    extra = set(value) - allowed
    missing = required - set(value)
    if extra or missing:
        raise ValueError(f"{path} has unknown keys {sorted(extra)} or missing keys {sorted(missing)}")
    return value


def validate_snapshot(snapshot: Any) -> None:
    root = _object(snapshot, "$", {"schema", "processes"}, {"schema", "processes"})
    if root["schema"] != SCHEMA_VERSION:
        raise ValueError(f"unsupported schema {root['schema']!r}; expected {SCHEMA_VERSION}")
    if not isinstance(root["processes"], list):
        raise TypeError("processes must be an array")
    pids: set[int] = set()
    for index, process in enumerate(root["processes"]):
        path = f"processes[{index}]"
        proc = _object(process, path, {"pid", "name", "capabilities", "namespaces", "uid_map"}, {"pid", "name"})
        if type(proc["pid"]) is not int or proc["pid"] < 0 or proc["pid"] in pids:
            raise ValueError(f"{path}.pid must be a unique non-negative integer")
        pids.add(proc["pid"])
        if not isinstance(proc["name"], str) or not proc["name"].strip():
            raise ValueError(f"{path}.name must be a non-empty string")
        caps = proc.get("capabilities")
        if caps is not None:
            caps = _object(caps, f"{path}.capabilities", set(SETS))
            for name, values in caps.items():
                if values is not None and (not isinstance(values, list) or any(v not in CAPABILITIES for v in values) or len(set(values)) != len(values)):
                    raise ValueError(f"{path}.capabilities.{name} must contain unique Linux capability names or null")
        namespaces = proc.get("namespaces")
        if namespaces is not None:
            namespaces = _object(namespaces, f"{path}.namespaces", set(NAMESPACES))
            if any(not isinstance(ns, str) or not ns for ns in namespaces.values()):
                raise ValueError(f"{path}.namespaces values must be non-empty namespace identifiers")
        maps = proc.get("uid_map")
        if maps is not None:
            if not isinstance(maps, list):
                raise ValueError(f"{path}.uid_map must be an array or null")
            for mapping in maps:
                item = _object(mapping, f"{path}.uid_map[]", {"inside", "outside", "length"}, {"inside", "outside", "length"})
                if any(type(item[k]) is not int or item[k] < 0 for k in item) or item["length"] == 0:
                    raise ValueError(f"{path}.uid_map entries require non-negative IDs and positive length")
                if item["inside"] + item["length"] > 2**32 or item["outside"] + item["length"] > 2**32:
                    raise ValueError(f"{path}.uid_map range overflows 32-bit UID space")


def _set(caps: dict | None, name: str) -> set[str] | None:
    values = None if caps is None else caps.get(name)
    return None if values is None else set(values)


def analyze(snapshot: dict) -> dict:
    validate_snapshot(snapshot)
    findings = []
    for process in snapshot["processes"]:
        caps = process.get("capabilities")
        effective, bounding = _set(caps, "effective"), _set(caps, "bounding")
        namespaces = process.get("namespaces")
        unknown = []
        if caps is None:
            unknown.append("capabilities")
        elif effective is None:
            unknown.append("effective capability set")
        if caps is not None and bounding is None:
            unknown.append("bounding capability set")
        if namespaces is None:
            unknown.append("namespaces")
        else:
            unknown.extend(f"namespace {name} membership" for name in NAMESPACES if name not in namespaces)
        if process.get("uid_map") is None:
            unknown.append("uid_map")
        elif namespaces and namespaces.get("user") == "host" and not process["uid_map"]:
            unknown.append("host user namespace membership lacks UID mapping metadata")

        def emit(rule: str, severity: str, summary: str, paths: list[str], confidence: str,
                 process: dict = process, unknown: list = unknown) -> None:
            findings.append({"rule_id": rule, "severity": severity, "pid": process["pid"], "process": process["name"],
                             "summary": summary, "evidence_paths": paths, "confidence": confidence,
                             "unknown": sorted(set(unknown))})

        if effective is not None:
            outside_bounding = effective - bounding if bounding is not None else set()
            if outside_bounding:
                unknown.append("effective set is inconsistent with bounding set")
            for cap, severity, effect in (
                ("CAP_SYS_ADMIN", "critical", "broad system administration operations"),
                ("CAP_SYS_PTRACE", "high", "inspection or control of other processes"),
                ("CAP_SYS_MODULE", "critical", "kernel module operations"),
                ("CAP_SYS_RAWIO", "critical", "raw device I/O"),
                ("CAP_NET_ADMIN", "high", "network configuration operations"),
                ("CAP_NET_RAW", "medium", "raw network sockets"),
                ("CAP_DAC_OVERRIDE", "high", "bypass of discretionary file permissions"),
            ):
                if cap in effective:
                    paths = ["process.capabilities.effective"]
                    if bounding is not None and cap in bounding:
                        paths.append("process.capabilities.bounding")
                    emit("CAP-001", severity, f"{cap} is effective, allowing {effect}", paths,
                         "high" if bounding is not None else "medium")

        if namespaces:
            host_user = namespaces.get("user") == "host"
            host_pid = namespaces.get("pid") == "host"
            host_mount = namespaces.get("mount") == "host"
            if host_user and host_pid and host_mount and effective and "CAP_SYS_PTRACE" in effective:
                emit("NS-001", "critical", "effective CAP_SYS_PTRACE with host user, pid, and mount namespace membership increases host process exposure",
                     ["process.capabilities.effective", "process.namespaces.user", "process.namespaces.pid", "process.namespaces.mount"], "high")
            if host_user and host_mount and effective and "CAP_SYS_ADMIN" in effective:
                emit("NS-002", "critical", "effective CAP_SYS_ADMIN with host user and mount namespace membership increases host filesystem exposure",
                     ["process.capabilities.effective", "process.namespaces.user", "process.namespaces.mount"], "high")
        if unknown:
            emit("META-001", "info", "security metadata is incomplete; exposure conclusions may be partial", ["process"], "low")
        
    findings.sort(key=lambda f: (f["pid"], f["rule_id"], f["summary"]))
    return {"schema": SCHEMA_VERSION, "findings": findings}


def compare(before: dict, after: dict) -> dict:
    old_findings = analyze(before)["findings"]
    new_findings = analyze(after)["findings"]
    key = lambda finding: (finding["pid"], finding["rule_id"], finding["summary"])
    old = {key(finding): finding for finding in old_findings if finding["rule_id"] != "META-001"}
    new = {key(finding): finding for finding in new_findings if finding["rule_id"] != "META-001"}
    changes = []
    for kind, source, target in (("introduced", new, old), ("removed", old, new)):
        for identity, finding in source.items():
            if identity not in target:
                changes.append({"kind": kind, "rule_id": finding["rule_id"], "pid": finding["pid"],
                                "process": finding["process"], "summary": finding["summary"],
                                "evidence_paths": finding["evidence_paths"]})
    changes.sort(key=lambda change: (change["pid"], change["rule_id"], change["kind"], change["summary"]))
    return {"schema": SCHEMA_VERSION, "changes": changes}
