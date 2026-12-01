"""Wheel reading, static native inspection, and target compatibility findings."""

from __future__ import annotations

import email
import json
import re
import zipfile
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

from .binary import BinaryFormatError, inspect_binary


@dataclass(frozen=True)
class AuditLimits:
    max_archive_bytes: int = 100 * 1024 * 1024
    max_members: int = 10000
    max_member_bytes: int = 32 * 1024 * 1024


@dataclass(frozen=True)
class Target:
    python: str
    abi: str
    platform: str
    architecture: str
    os: str
    libraries: tuple[str, ...] = ()


def _finding(rule: str, severity: str, message: str, file: str | None = None) -> dict[str, Any]:
    return {"rule": rule, "severity": severity, "message": message, "file": file}


def _wheel_tags(name: str) -> list[tuple[str, str, str]]:
    match = re.fullmatch(r".+-(py\w+(?:\.\w+)?|cp\d+\w*)-(\w+)-(\w+(?:\.\w+)*)\.whl", name)
    if not match:
        raise ValueError("wheel filename does not contain valid Python, ABI, and platform tags")
    return [(py, abi, plat) for py in match[1].split(".") for abi in match[2].split(".") for plat in match[3].split(".")]


def _target_match(tags: list[tuple[str, str, str]], target: Target) -> bool:
    for py, abi, plat in tags:
        py_ok = py == "py3" or py == target.python.replace(".", "") or py == f"cp{target.python.replace('.', '')}"
        abi_ok = abi in {"none", "abi3", target.abi}
        plat_ok = plat == "any" or target.platform in plat.split(".")
        if py_ok and abi_ok and plat_ok:
            return True
    return False


def _parse_target(raw: dict[str, Any]) -> Target:
    return Target(
        python=str(raw["python"]), abi=str(raw["abi"]), platform=str(raw["platform"]),
        architecture=str(raw["architecture"]), os=str(raw["os"]),
        libraries=tuple(str(x) for x in raw.get("libraries", [])),
    )


def audit_wheel(path: str | Path, target_data: dict[str, Any], limits: AuditLimits | None = None) -> dict[str, Any]:
    limits = limits or AuditLimits()
    path = Path(path)
    target = _parse_target(target_data)
    findings: list[dict[str, Any]] = []
    result: dict[str, Any] = {"schema_version": 1, "artifact": path.name, "target": asdict(target), "tags": [], "extensions": [], "findings": findings, "compatible": False}
    try:
        size = path.stat().st_size
        if size > limits.max_archive_bytes:
            findings.append(_finding("archive.size", "error", f"archive is {size} bytes; limit is {limits.max_archive_bytes}", str(path)))
            return result
        with zipfile.ZipFile(path) as archive:
            infos = archive.infolist()
            if len(infos) > limits.max_members:
                findings.append(_finding("archive.members", "error", f"archive has {len(infos)} members; limit is {limits.max_members}", str(path)))
                return result
            if any(info.file_size > limits.max_member_bytes for info in infos):
                findings.append(_finding("archive.member_size", "error", "archive member exceeds configured uncompressed size limit", str(path)))
                return result
            tags = _wheel_tags(path.name)
            result["tags"] = [{"python": p, "abi": a, "platform": pl} for p, a, pl in tags]
            if not _target_match(tags, target):
                findings.append(_finding("wheel.tag_compatibility", "error", "wheel filename tags do not match target Python, ABI, and platform", path.name))
            wheel_files = [i for i in infos if i.filename.endswith(".dist-info/WHEEL")]
            if len(wheel_files) != 1:
                findings.append(_finding("wheel.metadata", "error", "expected exactly one .dist-info/WHEEL metadata file", path.name))
            else:
                if wheel_files[0].file_size > limits.max_member_bytes:
                    findings.append(_finding("wheel.metadata_size", "error", "WHEEL metadata exceeds limit", wheel_files[0].filename))
                else:
                    metadata = email.message_from_bytes(archive.read(wheel_files[0]))
                    metadata_tags = set(metadata.get_all("Tag", []))
                    filename_tags = {f"{p}-{a}-{pl}" for p, a, pl in tags}
                    if metadata_tags and not metadata_tags.intersection(filename_tags):
                        findings.append(_finding("wheel.metadata_tags", "error", "WHEEL metadata tags disagree with filename tags", wheel_files[0].filename))
            for info in infos:
                lower = info.filename.lower()
                if not (lower.endswith((".so", ".pyd")) or ".so." in lower):
                    continue
                extension: dict[str, Any] = {"path": info.filename}
                if info.file_size > limits.max_member_bytes:
                    findings.append(_finding("binary.size", "error", "native extension exceeds member size limit", info.filename))
                    result["extensions"].append(extension)
                    continue
                try:
                    binary = inspect_binary(archive.read(info))
                    extension.update({"format": binary.format, "architecture": binary.architecture, "dependencies": list(binary.dependencies)})
                    if binary.architecture != target.architecture:
                        findings.append(_finding("binary.architecture", "error", f"{binary.format} architecture {binary.architecture} does not match target {target.architecture}", info.filename))
                    if target.os == "linux" and binary.format != "ELF" or target.os == "windows" and binary.format != "PE":
                        findings.append(_finding("binary.object_format", "error", f"{binary.format} object format is incompatible with target OS {target.os}", info.filename))
                    missing = sorted(set(binary.dependencies) - set(target.libraries))
                    for dep in missing:
                        findings.append(_finding("binary.dependency", "error", f"declared dependency {dep!r} is absent from target library set", info.filename))
                except BinaryFormatError as exc:
                    extension.update({"format": "unsupported_or_malformed", "error": str(exc)})
                    findings.append(_finding("binary.unsupported", "error", str(exc), info.filename))
                result["extensions"].append(extension)
    except (OSError, zipfile.BadZipFile, RuntimeError, ValueError) as exc:
        findings.append(_finding("archive.invalid", "error", str(exc), str(path)))
    result["compatible"] = not findings
    return result


def load_target(path: str | Path) -> dict[str, Any]:
    with Path(path).open(encoding="utf-8") as handle:
        raw = json.load(handle)
    if not isinstance(raw, dict):
        raise TypeError("target matrix must be a JSON object")
    return raw
