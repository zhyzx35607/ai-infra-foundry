from __future__ import annotations

import json

from async_task_auditor.analyzer import analyze_source
from async_task_auditor.cli import main


def test_lifecycle_patterns_and_locations() -> None:
    source = """\
import asyncio

async def clean():
    task = asyncio.create_task(work())
    alias = task
    await alias

async def leak():
    asyncio.create_task(work())

async def grouped():
    async with asyncio.TaskGroup() as group:
        group.create_task(work())
"""
    findings = analyze_source(source, "fixture.py")
    assert [(item.rule, item.line, item.column, item.confidence) for item in findings] == [
        ("ASYNC001", 9, 4, "high")
    ]
    assert findings[0].evidence[0] == "task created at line 9"


def test_branch_resolution_requires_both_paths() -> None:
    source = """\
async def maybe(flag):
    task = asyncio.create_task(work())
    if flag:
        await task
"""
    assert [item.line for item in analyze_source(source)] == [2]


def test_cli_output_exclusion_and_exit_status(tmp_path, capsys) -> None:
    (tmp_path / "bad.py").write_text("async def f():\n    asyncio.create_task(work())\n", encoding="utf-8")
    (tmp_path / "ignored.py").write_text("async def f():\n    asyncio.create_task(work())\n", encoding="utf-8")
    assert main([str(tmp_path), "--exclude", "ignored.py", "--format", "json"]) == 1
    output = json.loads(capsys.readouterr().out)
    assert len(output["findings"]) == 1
    finding = output["findings"][0]
    assert finding["line"] == 2
    assert finding["path"].endswith("bad.py")
    assert main([str(tmp_path / "bad.py"), "--exit-zero"]) == 0
    assert "ASYNC001" in capsys.readouterr().out
