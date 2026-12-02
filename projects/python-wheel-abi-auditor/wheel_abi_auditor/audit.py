"""Bounded, static inspection of Python wheel archives."""

from __future__ import annotations

import email
import json
import re
import zipfile
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

from .archive import ArchiveLimits, ArchiveMember, ArchiveSafetyError, inspect_archive
from .binary import BinaryFormatError, inspect_binary


@dataclass(frozen=True)
class Target:
    python: str
    abi: str
    platform: str
    architecture: str
    os: str
    libraries: tuple[str, ...] = ()


def _finding(rule: str, severity: str, message: str, evidence: Any) -> dict[str, Any]:
    return {"rule": rule, "severity": severity, "message": message, "evidence": evidence}


def _filename_tags(filename: str) -> list[tuple[str, str, str]]:
    if not filename.endswith(".whl"):
        raise ValueError("artifact filename must end in .whl")
    # Wheel distribution/version fields may contain hyphens only as separators;
    # tags themselves are the final three components and may use dot compression.
    parts = filename[:-4].rsplit("-", 3)
    if len(parts) != 4 or not all(parts):
        raise ValueError("wheel filename must contain distribution, version, and three tags")
    py_tag, abi_tag, plat_tag = parts[1:]
    valid = re.compile(r"^[A-Za-z0-9_]+(?:\.[A-Za-z0-9_]+)*$")
    if not all(valid.fullmatch(tag) for tag in (py_tag, abi_tag, plat_tag)):
        raise ValueError("wheel filename contains an invalid compatibility tag")
    return [
        (p, a, t)
        for p in py_tag.split(".")
        for a in abi_tag.split(".")
        for t in plat_tag.split(".")
    ]


def _tag_matches(tag: tuple[str, str, str], target: Target) -> bool:
    py, abi, platform = tag
    py_digits = target.python.replace(".", "")
    py_ok = py in {"py3", "py2.py3", target.python, py_digits, f"cp{py_digits}"}
    abi_ok = abi in {"none", "abi3", target.abi}
    plat_ok = platform == "any" or platform == target.platform
    return py_ok and abi_ok and plat_ok


def _parse_target(raw: dict[str, Any]) -> Target:
    required = {"python", "abi", "platform", "architecture", "os"}
    missing = sorted(required - raw.keys())
    if missing:
        raise ValueError(f"target is missing required fields: {', '.join(missing)}")
    return Target(
        *(str(raw[key]) for key in ("python", "abi", "platform", "architecture", "os")),
        tuple(str(item) for item in raw.get("libraries", [])),
    )


def audit_wheel(
    path: str | Path, target_data: dict[str, Any], limits: ArchiveLimits | None = None
) -> dict[str, Any]:
    path = Path(path)
    target = _parse_target(target_data)
    result: dict[str, Any] = {
        "schema_version": 1,
        "artifact": path.name,
        "target": asdict(target),
        "tags": [],
        "native_binaries": [],
        "external_dependencies": [],
        "findings": [],
        "compatible": False,
    }
    findings: list[dict[str, Any]] = result["findings"]
    members: list[ArchiveMember] = []
    try:
        tags = _filename_tags(path.name)
        result["tags"] = [{"python": p, "abi": a, "platform": t} for p, a, t in tags]
        if not any(_tag_matches(tag, target) for tag in tags):
            findings.append(
                _finding(
                    "wheel.tag_compatibility",
                    "error",
                    "wheel filename tags do not match the target",
                    {"wheel_tags": result["tags"], "target": asdict(target)},
                )
            )
        members = inspect_archive(path, limits or ArchiveLimits())

        wheel_meta = [item for item in members if item.name.endswith(".dist-info/WHEEL")]
        core_meta = [item for item in members if item.name.endswith(".dist-info/METADATA")]
        if len(wheel_meta) != 1:
            findings.append(
                _finding(
                    "wheel.metadata",
                    "error",
                    "expected exactly one .dist-info/WHEEL file",
                    {"matches": [m.name for m in wheel_meta]},
                )
            )
        else:
            parsed = email.message_from_bytes(wheel_meta[0].data)
            metadata_tags = set(parsed.get_all("Tag", []))
            filename_tag_strings = {f"{p}-{a}-{t}" for p, a, t in tags}
            if not metadata_tags:
                findings.append(
                    _finding(
                        "wheel.metadata_tags_missing",
                        "warning",
                        "WHEEL metadata declares no Tag fields",
                        {"file": wheel_meta[0].name},
                    )
                )
            elif not metadata_tags.issubset(filename_tag_strings):
                findings.append(
                    _finding(
                        "wheel.metadata_tags",
                        "error",
                        "WHEEL metadata tags disagree with filename",
                        {
                            "file": wheel_meta[0].name,
                            "metadata_tags": sorted(metadata_tags),
                            "filename_tags": sorted(filename_tag_strings),
                        },
                    )
                )
        if len(core_meta) != 1:
            findings.append(
                _finding(
                    "wheel.distribution_metadata",
                    "warning",
                    "expected exactly one .dist-info/METADATA file",
                    {"matches": [m.name for m in core_meta]},
                )
            )
        else:
            metadata = email.message_from_bytes(core_meta[0].data)
            requirements = sorted(metadata.get_all("Requires-Dist", []))
            result["external_dependencies"] = requirements
            for requirement in requirements:
                findings.append(
                    _finding(
                        "dependency.declared",
                        "info",
                        f"declared runtime dependency: {requirement}",
                        {"file": core_meta[0].name, "requires_dist": requirement},
                    )
                )
            if metadata.get("Requires-Python"):
                requirement = metadata["Requires-Python"]
                if not _specifier_may_include(requirement, target.python):
                    findings.append(
                        _finding(
                            "dependency.python_version",
                            "error",
                            "Requires-Python excludes target interpreter",
                            {"requires_python": requirement, "target_python": target.python},
                        )
                    )

        for member in members:
            if not _looks_native(member.name):
                continue
            try:
                binary = inspect_binary(member.data)
            except BinaryFormatError as exc:
                findings.append(
                    _finding("binary.unsupported", "error", str(exc), {"file": member.name})
                )
                continue
            record = {
                "path": member.name,
                "format": binary.format,
                "architecture": binary.architecture,
                "dependencies": list(binary.dependencies),
            }
            result["native_binaries"].append(record)
            if binary.architecture != target.architecture:
                findings.append(
                    _finding(
                        "binary.architecture",
                        "error",
                        "native binary architecture differs from target",
                        {
                            "file": member.name,
                            "actual": binary.architecture,
                            "expected": target.architecture,
                        },
                    )
                )
            expected_format = {
                "linux": "ELF",
                "windows": "PE",
                "macos": "Mach-O",
                "darwin": "Mach-O",
            }.get(target.os.lower())
            if expected_format and binary.format != expected_format:
                findings.append(
                    _finding(
                        "binary.object_format",
                        "error",
                        "native binary format differs from target OS",
                        {"file": member.name, "actual": binary.format, "expected": expected_format},
                    )
                )
            for dep in binary.dependencies:
                if dep not in target.libraries:
                    findings.append(
                        _finding(
                            "binary.external_dependency",
                            "warning",
                            f"native dependency {dep!r} is not declared available on target",
                            {"file": member.name, "dependency": dep},
                        )
                    )
    except ArchiveSafetyError as exc:
        message = str(exc)
        if message.startswith("unsafe member path:"):
            rule = "archive.path_traversal"
        elif message.startswith("invalid ZIP archive:"):
            rule = "archive.invalid"
        else:
            rule = "archive.resource_limit"
        findings.append(_finding(rule, "error", message, {"file": path.name}))
    except (OSError, ValueError, zipfile.BadZipFile, RuntimeError) as exc:
        findings.append(_finding("archive.invalid", "error", str(exc), {"file": path.name}))
    findings.sort(key=lambda item: (item["rule"], json.dumps(item["evidence"], sort_keys=True)))
    # Same import stem can cause native modules to shadow one another on install.
    native_by_stem: dict[str, list[str]] = {}
    for member in members:
        path_name = member.name
        if not _looks_native(path_name):
            continue
        basename = path_name.rsplit("/", 1)[-1]
        # CPython extension suffixes contain platform fields separated by hyphens.
        stem = re.sub(r"\.cpython-[0-9]+.*(?=\.so$)", "", basename, flags=re.IGNORECASE)
        stem = re.sub(r"\.abi[0-9]+(?=\.so$)", "", stem, flags=re.IGNORECASE)
        stem = re.sub(r"\.(?:so|pyd|dylib|dll)(?:\..*)?$", "", stem, flags=re.IGNORECASE)
        native_by_stem.setdefault(stem, []).append(path_name)
    for stem, paths in sorted(native_by_stem.items()):
        if len(paths) > 1:
            findings.append(_finding(
                "binary.extension_conflict", "error",
                "multiple native extensions share an import stem",
                {"stem": stem, "files": sorted(paths)},
            ))
    findings.sort(key=lambda item: (item["rule"], json.dumps(item["evidence"], sort_keys=True)))
    result["compatible"] = not any(item["severity"] == "error" for item in findings)
    return result


def _looks_native(name: str) -> bool:
    lower = name.lower()
    return lower.endswith((".so", ".pyd", ".dylib", ".dll")) or ".so." in lower or (".cpython-" in lower and lower.endswith(".so"))


def _specifier_may_include(specifier: str, version: str) -> bool:
    """Conservative check for common exact and boundary Requires-Python constraints."""
    current = tuple(int(part) for part in re.findall(r"\d+", version))
    for raw in specifier.split(","):
        match = re.fullmatch(r"\s*(>=|>|<=|<|==|!=)\s*(\d+(?:\.\d+)*)\s*", raw)
        if not match:
            return True
        op, text = match.groups()
        bound = tuple(int(part) for part in text.split("."))
        width = max(len(current), len(bound))
        left, right = current + (0,) * (width - len(current)), bound + (0,) * (width - len(bound))
        ok = {
            ">=": left >= right,
            ">": left > right,
            "<=": left <= right,
            "<": left < right,
            "==": left == right,
            "!=": left != right,
        }[op]
        if not ok:
            return False
    return True


def load_target(path: str | Path) -> dict[str, Any]:
    raw = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(raw, dict):
        raise TypeError("target matrix must be a JSON object")
    return raw
