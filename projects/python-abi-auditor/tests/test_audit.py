from __future__ import annotations

import io
import json
import struct
import zipfile

from python_abi_auditor import AuditLimits, audit_wheel
from python_abi_auditor.cli import main

TARGET = {
    "python": "3.11", "abi": "cp311", "platform": "manylinux_2_17_x86_64",
    "architecture": "x86_64", "os": "linux", "libraries": ["libc.so.6"],
}


def elf64_x86_64() -> bytes:
    ident = b"\x7fELF" + bytes([2, 1, 1]) + bytes(9)
    header = struct.pack("<HHIQQQIHHHHHH", 3, 62, 1, 0, 64, 0, 0, 64, 56, 0, 0, 0, 0)
    return ident + header


def wheel_bytes(filename: str, native: bytes) -> bytes:
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as wheel:
        wheel.writestr("demo-1.0.dist-info/WHEEL", "Wheel-Version: 1.0\nTag: cp311-cp311-manylinux_2_17_x86_64\n")
        wheel.writestr("demo/native.so", native)
    return out.getvalue()


def save_wheel(tmp_path, filename: str, native: bytes):
    path = tmp_path / filename
    path.write_bytes(wheel_bytes(filename, native))
    return path


def test_compatible_wheel_is_audited_without_execution(tmp_path):
    wheel = save_wheel(tmp_path, "demo-1.0-cp311-cp311-manylinux_2_17_x86_64.whl", elf64_x86_64())
    report = audit_wheel(wheel, TARGET)
    assert report["compatible"] is True
    assert report["extensions"][0]["format"] == "ELF"
    assert report["findings"] == []
    assert json.dumps(report, sort_keys=True) == json.dumps(audit_wheel(wheel, TARGET), sort_keys=True)


def test_tag_mismatch_malformed_binary_and_limits_are_reported(tmp_path):
    wheel = save_wheel(tmp_path, "demo-1.0-cp310-cp310-win_amd64.whl", b"not an executable")
    report = audit_wheel(wheel, TARGET)
    rules = {item["rule"] for item in report["findings"]}
    assert {"wheel.tag_compatibility", "binary.unsupported"} <= rules
    oversize = audit_wheel(wheel, TARGET, AuditLimits(max_archive_bytes=1))
    assert oversize["findings"][0]["rule"] == "archive.size"


def test_cli_emits_stable_json_and_nonzero_for_incompatibility(tmp_path, monkeypatch, capsys):
    wheel = save_wheel(tmp_path, "demo-1.0-cp311-cp311-manylinux_2_17_x86_64.whl", b"bad")
    target = tmp_path / "target.json"
    target.write_text(json.dumps(TARGET), encoding="utf-8")
    monkeypatch.setattr("sys.argv", ["python-abi-auditor", str(wheel), "--target", str(target)])
    assert main() == 1
    first = capsys.readouterr().out
    monkeypatch.setattr("sys.argv", ["python-abi-auditor", str(wheel), "--target", str(target)])
    assert main() == 1
    assert capsys.readouterr().out == first
