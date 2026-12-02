"""Rules for interpreting captured process metadata; never reads host process state."""

from __future__ import annotations

from itertools import pairwise
from typing import Any

SCHEMA_VERSION = "1.0"
CAPABILITIES = {
    "CAP_CHOWN": 0, "CAP_DAC_OVERRIDE": 1, "CAP_DAC_READ_SEARCH": 2,
    "CAP_FOWNER": 3, "CAP_FSETID": 4, "CAP_KILL": 5, "CAP_SETGID": 6,
    "CAP_SETUID": 7, "CAP_SETPCAP": 8, "CAP_LINUX_IMMUTABLE": 9,
    "CAP_NET_BIND_SERVICE": 10, "CAP_NET_BROADCAST": 11, "CAP_NET_ADMIN": 12,
    "CAP_NET_RAW": 13, "CAP_IPC_LOCK": 14, "CAP_IPC_OWNER": 15,
    "CAP_SYS_MODULE": 16, "CAP_SYS_RAWIO": 17, "CAP_SYS_CHROOT": 18,
    "CAP_SYS_PTRACE": 19, "CAP_SYS_PACCT": 20, "CAP_SYS_ADMIN": 21,
    "CAP_SYS_BOOT": 22, "CAP_SYS_NICE": 23, "CAP_SYS_RESOURCE": 24,
    "CAP_SYS_TIME": 25, "CAP_SYS_TTY_CONFIG": 26, "CAP_MKNOD": 27,
    "CAP_LEASE": 28, "CAP_AUDIT_WRITE": 29, "CAP_AUDIT_CONTROL": 30,
    "CAP_SETFCAP": 31, "CAP_MAC_OVERRIDE": 32, "CAP_MAC_ADMIN": 33,
    "CAP_SYSLOG": 34, "CAP_WAKE_ALARM": 35, "CAP_BLOCK_SUSPEND": 36,
    "CAP_AUDIT_READ": 37, "CAP_PERFMON": 38, "CAP_BPF": 39,
    "CAP_CHECKPOINT_RESTORE": 40,
}
HOST_RELEVANT = {"CAP_SYS_ADMIN", "CAP_SYS_PTRACE", "CAP_SYS_MODULE", "CAP_SYS_RAWIO",
                 "CAP_SYS_BOOT", "CAP_SYS_TIME", "CAP_BPF", "CAP_PERFMON", "CAP_NET_ADMIN"}
NS_TYPES = ("user", "mnt", "pid", "net", "ipc", "uts", "cgroup", "time")


def _cap_set(raw: Any, path: str, issues: list[dict[str, str]]) -> set[str] | None:
    if raw is None:
        issues.append({"path": path, "reason": "metadata_missing"})
        return None
    if not isinstance(raw, list):
        issues.append({"path": path, "reason": "expected_array"})
        return None
    result: set[str] = set()
    for i, value in enumerate(raw):
        name = value.upper() if isinstance(value, str) else ""
        if name.startswith("CAP_") and name in CAPABILITIES:
            result.add(name)
        elif isinstance(value, int) and not isinstance(value, bool) and 0 <= value <= 40:
            result.add(next(name for name, bit in CAPABILITIES.items() if bit == value))
        else:
            issues.append({"path": f"{path}/{i}", "reason": "unknown_capability"})
    return result


def _mapping_valid(value: Any) -> bool:
    if not isinstance(value, list) or not value:
        return False
    rows = []
    for row in value:
        if not isinstance(row, dict) or any(type(row.get(k)) is not int for k in ("inside", "outside", "length")):
            return False
        if row["inside"] < 0 or row["outside"] < 0 or row["length"] <= 0:
            return False
        rows.append((row["inside"], row["inside"] + row["length"], row["outside"], row["outside"] + row["length"]))
    rows.sort()
    return (all(a[1] <= b[0] for a, b in pairwise(sorted(rows, key=lambda row: row[0])))
            and all(a[3] <= b[2] for a, b in pairwise(sorted(rows, key=lambda row: row[2]))))


def _snapshot(snapshot: Any) -> tuple[dict[str, Any] | None, list[dict[str, str]]]:
    issues: list[dict[str, str]] = []
    if not isinstance(snapshot, dict):
        return None, [{"path": "", "reason": "expected_object"}]
    if snapshot.get("schema_version") != SCHEMA_VERSION:
        issues.append({"path": "/schema_version", "reason": "unsupported_schema_version"})
    processes = snapshot.get("processes")
    if not isinstance(processes, list):
        issues.append({"path": "/processes", "reason": "expected_array"})
        return None, issues
    ids = set()
    normalized = []
    for index, proc in enumerate(processes):
        base = f"/processes/{index}"
        if not isinstance(proc, dict) or not isinstance(proc.get("pid"), int):
            issues.append({"path": base, "reason": "invalid_process"})
            continue
        pid = proc["pid"]
        if pid in ids:
            issues.append({"path": f"{base}/pid", "reason": "duplicate_pid"})
            continue
        ids.add(pid)
        pissues: list[dict[str, str]] = []
        caps = proc.get("capabilities") if isinstance(proc.get("capabilities"), dict) else {}
        sets = {key: _cap_set(caps.get(key), f"{base}/capabilities/{key}", pissues)
                for key in ("effective", "permitted", "inheritable", "bounding", "ambient")}
        namespaces = proc.get("namespaces")
        if not isinstance(namespaces, dict):
            namespaces = {}
        for ns in NS_TYPES:
            if ns not in namespaces:
                pissues.append({"path": f"{base}/namespaces/{ns}", "reason": "metadata_missing"})
            elif namespaces[ns] is not None and (not isinstance(namespaces[ns], (str, int)) or isinstance(namespaces[ns], bool)):
                pissues.append({"path": f"{base}/namespaces/{ns}", "reason": "invalid_namespace_id"})
        mappings = proc.get("uid_map")
        if not _mapping_valid(mappings):
            pissues.append({"path": f"{base}/uid_map", "reason": "missing_or_invalid_mapping"})
        normalized.append({"pid": pid, "name": str(proc.get("name", "")), "sets": sets,
                           "namespaces": namespaces, "uid_map": mappings, "path": base, "issues": pissues})
        issues.extend(pissues)
    return {"processes": normalized}, issues


def validate_snapshot(snapshot: Any) -> None:
    """Reject unsupported versions while retaining field-level unknowns for analysis."""
    parsed, issues = _snapshot(snapshot)
    if parsed is None or any(issue["reason"] == "unsupported_schema_version" for issue in issues):
        raise ValueError("snapshot must follow schema version 1.0")


def _finding(rule: str, severity: str, pid: int, message: str, evidence: list[str], confidence: str) -> dict[str, Any]:
    return {"rule_id": rule, "severity": severity, "pid": pid, "message": message,
            "evidence_paths": evidence, "confidence": confidence}


def analyze(snapshot: Any) -> dict[str, Any]:
    """Analyze one version-1 snapshot and return stable JSON-compatible findings."""
    parsed, issues = _snapshot(snapshot)
    findings: list[dict[str, Any]] = []
    if parsed:
        for proc in parsed["processes"]:
            pid, path, sets = proc["pid"], proc["path"], proc["sets"]
            effective, permitted, bounding = (sets[k] for k in ("effective", "permitted", "bounding"))
            if effective is not None and permitted is not None and not effective <= permitted:
                findings.append(_finding("CAP-001", "error", pid, "Effective capabilities exceed permitted set.",
                    [f"{path}/capabilities/effective", f"{path}/capabilities/permitted"], "high"))
            if effective is not None and bounding is not None and effective - bounding:
                findings.append(_finding("CAP-002", "warning", pid,
                    "Effective capabilities are absent from the captured bounding set.",
                    [f"{path}/capabilities/effective", f"{path}/capabilities/bounding"], "medium"))
            if effective is not None:
                for cap in sorted(effective & HOST_RELEVANT):
                    findings.append(_finding("CAP-003", "high", pid,
                        f"Host-relevant capability {cap} is effective.",
                        [f"{path}/capabilities/effective"], "high"))
            ns = proc["namespaces"]
            if effective and "CAP_SYS_ADMIN" in effective:
                for ns_type in ("mnt", "pid", "net", "ipc", "uts", "cgroup"):
                    if ns.get(ns_type) is not None:
                        findings.append(_finding("NS-001", "high", pid,
                            f"CAP_SYS_ADMIN is effective with captured {ns_type} namespace membership; host reach depends on the user namespace mapping.",
                            [f"{path}/capabilities/effective", f"{path}/namespaces/{ns_type}"],
                            "medium" if ns.get("user") is None else "high"))
            if ns.get("user") is not None and not _mapping_valid(proc["uid_map"]):
                findings.append(_finding("NS-002", "unknown", pid,
                    "User namespace is recorded but UID mapping is absent or invalid.",
                    [f"{path}/namespaces/user", f"{path}/uid_map"], "low"))
    findings.sort(key=lambda item: (item["pid"], item["rule_id"], item["evidence_paths"], item["message"]))
    return {"schema_version": SCHEMA_VERSION, "mode": "snapshot", "findings": findings,
            "unknowns": sorted(issues, key=lambda item: (item["path"], item["reason"]))}


def compare(before: Any, after: Any) -> dict[str, Any]:
    """Attribute additions/removals in capabilities and namespace membership."""
    old = _snapshot(before)
    new = _snapshot(after)
    if old[0] is None or new[0] is None:
        raise ValueError("both snapshots must provide a processes array")
    old_by = {p["pid"]: p for p in old[0]["processes"]}
    new_by = {p["pid"]: p for p in new[0]["processes"]}
    findings: list[dict[str, Any]] = []
    unknowns = [{"snapshot": side, **issue} for side, result in (("before", old), ("after", new)) for issue in result[1]]
    for pid in sorted(old_by.keys() | new_by.keys()):
        a, b = old_by.get(pid), new_by.get(pid)
        if a is None or b is None:
            findings.append(_finding("DIFF-001", "info", pid,
                "Process was added." if a is None else "Process was removed.",
                [f"/processes/pid={pid}"], "high"))
            continue
        for key in ("effective", "permitted", "inheritable", "bounding", "ambient"):
            left, right = a["sets"][key], b["sets"][key]
            if left is None or right is None:
                continue
            added, removed = sorted(right-left), sorted(left-right)
            if added:
                sev = "high" if key == "effective" and set(added) & HOST_RELEVANT else "warning"
                findings.append(_finding("DIFF-CAP-ADD", sev, pid,
                    f"{key.title()} capability set gained: {', '.join(added)}.",
                    [f"{a['path']}/capabilities/{key}", f"{b['path']}/capabilities/{key}"], "high"))
            if removed:
                findings.append(_finding("DIFF-CAP-DROP", "info", pid,
                    f"{key.title()} capability set dropped: {', '.join(removed)}.",
                    [f"{a['path']}/capabilities/{key}", f"{b['path']}/capabilities/{key}"], "high"))
        for ns_type in NS_TYPES:
            left, right = a["namespaces"].get(ns_type), b["namespaces"].get(ns_type)
            if left is not None and right is not None and left != right:
                findings.append(_finding("DIFF-NS-CHANGE", "warning", pid,
                    f"{ns_type} namespace membership changed from {left} to {right}.",
                    [f"{a['path']}/namespaces/{ns_type}", f"{b['path']}/namespaces/{ns_type}"], "high"))
                if left != "host" and right == "host":
                    findings.append(_finding("DIFF-NS-HOST-ENTRY", "high", pid,
                        f"{ns_type} namespace membership expanded to the host namespace.",
                        [f"{a['path']}/namespaces/{ns_type}", f"{b['path']}/namespaces/{ns_type}"], "high"))
        left_user, right_user = a["namespaces"].get("user"), b["namespaces"].get("user")
        if left_user is not None and right_user is not None and left_user != "host" and right_user == "host":
            findings.append(_finding("DIFF-NS-HOST-ENTRY", "critical", pid,
                "User namespace membership expanded to the host namespace.",
                [f"{a['path']}/namespaces/user", f"{b['path']}/namespaces/user"], "high"))
        if _mapping_valid(a["uid_map"]) and _mapping_valid(b["uid_map"]) and a["uid_map"] != b["uid_map"]:
            findings.append(_finding("DIFF-UID-MAP", "warning", pid, "UID mapping changed.",
                [f"{a['path']}/uid_map", f"{b['path']}/uid_map"], "high"))
    # Any newly effective host-relevant privilege is the primary exposure change.
    findings.sort(key=lambda item: (item["pid"], item["rule_id"], item["evidence_paths"], item["message"]))
    return {"schema_version": SCHEMA_VERSION, "mode": "comparison", "findings": findings,
            "unknowns": sorted(unknowns, key=lambda item: (item["snapshot"], item["path"], item["reason"]))}
