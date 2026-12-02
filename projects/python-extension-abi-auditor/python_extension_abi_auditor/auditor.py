"""Bounded wheel metadata and native-extension compatibility analysis."""

from __future__ import annotations

import email
import json
import re
import zipfile
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class ArchiveLimits:
    max_archive_bytes: int = 100 * 1024 * 1024
    max_members: int = 10_000
    max_member_bytes: int = 32 * 1024 * 1024
    max_total_uncompressed_bytes: int = 512 * 1024 * 1024
    max_compression_ratio: float = 200.0

    def __post_init__(self) -> None:
        if min(self.max_archive_bytes, self.max_members, self.max_member_bytes,
               self.max_total_uncompressed_bytes) <= 0 or self.max_compression_ratio <= 0:
            raise ValueError("archive limits must be positive")


@dataclass(frozen=True)
class WheelTag:
    python: str
    abi: str
    platform: str


@dataclass(frozen=True)
class Target:
    python: str
    abi: str
    platform: str
    architecture: str
    os: str


class WheelInputError(ValueError):
    """Invalid wheel filename, target, or archive structure."""


_TAG_PART = re.compile(r"^[A-Za-z0-9_]+(?:\.[A-Za-z0-9_]+)*$")
_NATIVE_SUFFIXES = (".so", ".pyd", ".dylib", ".dll")


def parse_wheel_filename(filename: str) -> list[WheelTag]:
    """Parse compressed Python, ABI, and platform tags from a wheel basename."""
    if not filename.endswith(".whl"):
        raise WheelInputError("wheel filename must end with .whl")
    parts = filename[:-4].split("-")
    if len(parts) < 5 or not all(parts):
        raise WheelInputError("wheel filename requires distribution, version, and three tags")
    py_tag, abi_tag, platform_tag = parts[-3:]
    if len(parts[:-3]) not in (2, 3):
        raise WheelInputError("wheel filename has malformed distribution and version fields")
    if not all(_TAG_PART.fullmatch(value) for value in (py_tag, abi_tag, platform_tag)):
        raise WheelInputError("wheel filename contains a malformed compatibility tag")
    return [WheelTag(py, abi, platform) for py in py_tag.split(".")
            for abi in abi_tag.split(".") for platform in platform_tag.split(".")]


def _target(raw: dict[str, Any]) -> Target:
    required = ("python", "abi", "platform", "architecture", "os")
    missing = [field for field in required if field not in raw]
    if missing:
        raise WheelInputError(f"target is missing required fields: {', '.join(missing)}")
    values = {field: raw[field] for field in required}
    if any(not isinstance(value, str) or not value for value in values.values()):
        raise WheelInputError("target fields must be non-empty strings")
    if not re.fullmatch(r"\d+\.\d+", values["python"]):
        raise WheelInputError("target python must use major.minor form, such as 3.11")
    return Target(**values)


def _python_matches(tag: str, target: Target) -> bool:
    major, minor = (int(part) for part in target.python.split("."))
    digits = f"{major}{minor}"
    if tag.startswith("cp") and tag[2:].isdigit() and len(tag[2:]) in (2, 3):
        floor = int(tag[2:][-1:])
        if target.abi == "abi3":
            return major == 3 and minor >= floor
        return tag == f"cp{digits}" and target.abi == f"cp{digits}"
    if tag in (f"py{major}", f"py{major}{minor}"):
        return True
    return tag in ("py2.py3",) and major in (2, 3)


def _tag_matches(tag: WheelTag, target: Target) -> bool:
    python_ok = _python_matches(tag.python, target)
    abi_ok = tag.abi == target.abi or tag.abi == "none" or tag.abi == "abi3"
    platform_ok = tag.platform == "any" or tag.platform == target.platform
    return python_ok and abi_ok and platform_ok


def _safe_name(name: str) -> bool:
    normalized = name.replace("\\", "/")
    parts = normalized.split("/")
    return bool(name) and not normalized.startswith("/") and not (
        len(normalized) > 1 and normalized[1] == ":"
    ) and all(part not in ("", ".", "..") for part in parts if part)


def _native(name: str) -> bool:
    lowered = name.lower()
    base = lowered.rsplit("/", 1)[-1]
    return lowered.endswith(_NATIVE_SUFFIXES) or ".so." in base


def _inspect(path: Path, limits: ArchiveLimits) -> tuple[list[tuple[str, bytes]], list[dict[str, str]]]:
    try:
        if path.stat().st_size > limits.max_archive_bytes:
            raise WheelInputError("archive exceeds configured size limit")
        with zipfile.ZipFile(path) as archive:
            infos = archive.infolist()
            if len(infos) > limits.max_members:
                raise WheelInputError("archive exceeds configured member-count limit")
            total = 0
            for info in infos:
                if not _safe_name(info.filename):
                    raise WheelInputError(f"unsafe archive member path: {info.filename!r}")
                if info.flag_bits & 1:
                    raise WheelInputError(f"encrypted member is unsupported: {info.filename!r}")
                if info.file_size > limits.max_member_bytes:
                    raise WheelInputError(f"archive member exceeds size limit: {info.filename!r}")
                total += info.file_size
                if total > limits.max_total_uncompressed_bytes:
                    raise WheelInputError("archive exceeds total uncompressed size limit")
                if info.file_size and (not info.compress_size or
                        info.file_size / info.compress_size > limits.max_compression_ratio):
                    raise WheelInputError(f"archive member exceeds compression ratio: {info.filename!r}")
            metadata: list[tuple[str, bytes]] = []
            native: list[dict[str, str]] = []
            for info in infos:
                if info.is_dir():
                    continue
                if info.filename.endswith((".dist-info/WHEEL", ".dist-info/METADATA")):
                    metadata.append((info.filename, archive.read(info)))
                if _native(info.filename):
                    native.append({"path": info.filename, "format": "unparsed"})
            return metadata, native
    except (OSError, zipfile.BadZipFile, RuntimeError) as exc:
        raise WheelInputError(f"invalid or unreadable wheel archive: {exc}") from exc


def audit_wheel(path: str | Path, target_data: dict[str, Any] | list[dict[str, Any]],
                limits: ArchiveLimits | None = None) -> dict[str, Any]:
    """Audit filename tags and bounded archive metadata against one or more targets."""
    artifact = Path(path)
    raw_targets = target_data if isinstance(target_data, list) else [target_data]
    targets = [_target(raw) for raw in raw_targets]
    if not targets:
        raise WheelInputError("target matrix must contain at least one target")
    findings: list[dict[str, Any]] = []
    tags: list[WheelTag] = []
    try:
        tags = parse_wheel_filename(artifact.name)
    except WheelInputError as exc:
        findings.append({"rule": "wheel.filename", "severity": "error", "message": str(exc),
                         "evidence": {"filename": artifact.name}})
    metadata: list[tuple[str, bytes]] = []
    native: list[dict[str, str]] = []
    try:
        metadata, native = _inspect(artifact, limits or ArchiveLimits())
    except WheelInputError as exc:
        findings.append({"rule": "archive.invalid", "severity": "error", "message": str(exc),
                         "evidence": {"filename": artifact.name}})
    wheel_files = [(name, data) for name, data in metadata if name.endswith(".dist-info/WHEEL")]
    core_files = [(name, data) for name, data in metadata if name.endswith(".dist-info/METADATA")]
    if len(wheel_files) != 1:
        findings.append({"rule": "wheel.metadata", "severity": "error",
                         "message": "expected exactly one .dist-info/WHEEL file",
                         "evidence": {"matches": sorted(name for name, _ in wheel_files)}})
    metadata_tags: set[str] = set()
    if len(wheel_files) == 1:
        wheel_message = email.message_from_bytes(wheel_files[0][1])
        metadata_tags = set(wheel_message.get_all("Tag", []))
        if not metadata_tags:
            findings.append({"rule": "wheel.metadata_tags_missing", "severity": "warning",
                             "message": "WHEEL metadata declares no Tag fields",
                             "evidence": {"file": wheel_files[0][0]}})
        elif tags and not metadata_tags.issubset({f"{t.python}-{t.abi}-{t.platform}" for t in tags}):
            findings.append({"rule": "wheel.metadata_tags", "severity": "error",
                             "message": "WHEEL metadata tags disagree with filename",
                             "evidence": {"metadata_tags": sorted(metadata_tags)}})
    if len(core_files) > 1:
        findings.append({"rule": "wheel.distribution_metadata", "severity": "error",
                         "message": "expected at most one .dist-info/METADATA file",
                         "evidence": {"matches": sorted(name for name, _ in core_files)}})
    for index, target in enumerate(targets):
        matched = any(_tag_matches(tag, target) for tag in tags)
        if not matched:
            findings.append({"rule": "wheel.tag_compatibility", "severity": "error",
                             "message": "wheel filename tags do not match target",
                             "evidence": {"target_index": index, "target": asdict(target)}})
    targets_report: list[dict[str, Any]] = []
    for index, target in enumerate(targets):
        compatible = any(_tag_matches(tag, target) for tag in tags)
        targets_report.append({"target": asdict(target), "compatible": compatible})
    findings.sort(key=lambda finding: (finding["rule"],
                                       json.dumps(finding["evidence"], sort_keys=True)))
    return {"schema_version": 1, "artifact": artifact.name,
            "tags": [asdict(tag) for tag in tags], "native_extensions": native,
            "targets": targets_report, "findings": findings,
            "compatible": bool(targets_report) and all(item["compatible"] for item in targets_report)
            and not any(item["severity"] == "error" for item in findings)}
