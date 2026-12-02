from __future__ import annotations

import io
import json
import zipfile

from wheel_abi_auditor import ArchiveLimits, audit_wheel

TARGET = {
    "python": "3.11",
    "abi": "cp311",
    "platform": "manylinux_2_17_x86_64",
    "architecture": "x86_64",
    "os": "linux",
    "libraries": ["libc.so.6"],
}
FILENAME = "demo-1.0-cp311-cp311-manylinux_2_17_x86_64.whl"


def make_wheel(entries: dict[str, bytes | str]) -> bytes:
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, body in entries.items():
            archive.writestr(name, body)
    return stream.getvalue()


def valid_entries() -> dict[str, bytes | str]:
    return {
        "demo-1.0.dist-info/WHEEL": "Wheel-Version: 1.0\nTag: cp311-cp311-manylinux_2_17_x86_64\n",
        "demo-1.0.dist-info/METADATA": "Metadata-Version: 2.1\nName: demo\nVersion: 1.0\nRequires-Dist: requests>=2\nRequires-Python: >=3.10\n",
        "demo/module.py": "value = 1\n",
    }


def test_report_contains_deterministic_tags_dependencies_and_metadata(tmp_path):
    path = tmp_path / FILENAME
    path.write_bytes(make_wheel(valid_entries()))
    first = audit_wheel(path, TARGET)
    assert first["compatible"] is True
    assert first["tags"] == [
        {"python": "cp311", "abi": "cp311", "platform": "manylinux_2_17_x86_64"}
    ]
    assert first["external_dependencies"] == ["requests>=2"]
    assert audit_wheel(path, TARGET) == first


def test_traversal_and_decompression_bomb_are_rejected(tmp_path):
    traversal = tmp_path / FILENAME
    traversal.write_bytes(make_wheel({**valid_entries(), "../outside": "bad"}))
    report = audit_wheel(traversal, TARGET)
    assert report["compatible"] is False
    assert any(f["rule"] == "archive.path_traversal" for f in report["findings"])

    bomb = tmp_path / FILENAME
    bomb.write_bytes(make_wheel({**valid_entries(), "payload.txt": "A" * 100_000}))
    report = audit_wheel(bomb, TARGET, ArchiveLimits(max_member_bytes=1024))
    assert any(f["rule"] == "archive.resource_limit" for f in report["findings"])


def test_invalid_zip_and_tag_mismatch_are_reported(tmp_path):
    path = tmp_path / "demo-1.0-cp310-cp310-win_amd64.whl"
    path.write_bytes(b"not a zip archive")
    result = audit_wheel(path, TARGET)
    assert {finding["rule"] for finding in result["findings"]} >= {
        "archive.invalid",
        "wheel.tag_compatibility",
    }


def test_cli_report_is_json_and_stable(tmp_path, monkeypatch, capsys):
    from wheel_abi_auditor.cli import main

    wheel = tmp_path / FILENAME
    wheel.write_bytes(make_wheel(valid_entries()))
    target = tmp_path / "target.json"
    target.write_text(json.dumps(TARGET), encoding="utf-8")
    monkeypatch.setattr("sys.argv", ["wheel-abi-auditor", str(wheel), "--target", str(target)])
    assert main() == 0
    first = capsys.readouterr().out
    monkeypatch.setattr("sys.argv", ["wheel-abi-auditor", str(wheel), "--target", str(target)])
    assert main() == 0
    assert capsys.readouterr().out == first


def test_duplicate_native_import_stems_are_conflicts(tmp_path):
    path = tmp_path / FILENAME
    entries = valid_entries()
    entries["demo.cpython-311-x86_64-linux-gnu.so"] = b"\x7fELF" + bytes(100)
    entries["demo.abi3.so"] = b"\x7fELF" + bytes(100)
    path.write_bytes(make_wheel(entries))
    report = audit_wheel(path, TARGET)
    assert any(f["rule"] == "binary.extension_conflict" for f in report["findings"])
