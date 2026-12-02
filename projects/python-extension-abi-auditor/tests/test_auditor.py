from __future__ import annotations

import io
import json
import zipfile

from python_extension_abi_auditor import ArchiveLimits, audit_wheel, parse_wheel_filename


def wheel(path, entries):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, content in entries.items():
            archive.writestr(name, content)
    path.write_bytes(buffer.getvalue())


def target(version="3.11", abi="cp311", platform="manylinux_2_17_x86_64"):
    return {"python": version, "abi": abi, "platform": platform,
            "architecture": "x86_64", "os": "linux"}


def entries(tag="cp311-cp311-manylinux_2_17_x86_64"):
    return {"demo-1.0.dist-info/WHEEL": f"Wheel-Version: 1.0\nTag: {tag}\n",
            "demo-1.0.dist-info/METADATA": "Metadata-Version: 2.1\n",
            "demo/_native.cpython-311-x86_64-linux-gnu.so": b"opaque binary"}


def test_filename_expands_compressed_tags_and_rejects_malformed_input():
    parsed = parse_wheel_filename("demo-1.0-cp310.cp311-abi3-manylinux_x86_64.whl")
    assert len(parsed) == 2
    try:
        parse_wheel_filename("demo-1.0-cp311-@@-linux.whl")
    except ValueError as exc:
        assert "malformed" in str(exc)
    else:
        raise AssertionError("malformed ABI tag was accepted")


def test_abi3_floor_and_matrix_findings_are_deterministic(tmp_path):
    artifact = tmp_path / "demo-1.0-cp39-abi3-manylinux_2_17_x86_64.whl"
    wheel(artifact, entries("cp39-abi3-manylinux_2_17_x86_64"))
    report = audit_wheel(artifact, [target("3.11", "abi3"), target("3.8", "abi3")])
    assert report["targets"][0]["compatible"] is True
    assert report["targets"][1]["compatible"] is False
    assert [item["rule"] for item in report["findings"]] == ["wheel.tag_compatibility"]
    assert audit_wheel(artifact, [target("3.11", "abi3"), target("3.8", "abi3")]) == report
    assert report["native_extensions"][0]["path"].endswith(".so")


def test_bad_archive_and_resource_limit_are_findings(tmp_path):
    artifact = tmp_path / "demo-1.0-cp311-cp311-manylinux_2_17_x86_64.whl"
    wheel(artifact, {**entries(), "payload": b"x" * 5000})
    report = audit_wheel(artifact, target(), ArchiveLimits(max_member_bytes=100))
    assert any(finding["rule"] == "archive.invalid" for finding in report["findings"])


def test_cli_emits_json_and_exit_code_for_incompatible_target(tmp_path, monkeypatch, capsys):
    from python_extension_abi_auditor.cli import main

    artifact = tmp_path / "demo-1.0-cp310-cp310-win_amd64.whl"
    wheel(artifact, entries("cp310-cp310-win_amd64"))
    target_file = tmp_path / "target.json"
    target_file.write_text(json.dumps(target()), encoding="utf-8")
    monkeypatch.setattr("sys.argv", ["auditor", str(artifact), "--target", str(target_file)])
    assert main() == 1
    report = json.loads(capsys.readouterr().out)
    assert report["compatible"] is False
