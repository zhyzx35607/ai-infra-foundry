from pathlib import Path

from cancel_analyzer import analyze_source, scan_paths


def test_cancellation_handling_and_task_extraction():
    fixture = Path(__file__).parent / "fixtures" / "paths.py"
    result = analyze_source(fixture.read_text(), str(fixture))
    swallowed = [item for item in result["findings"] if item["kind"] == "swallowed"]
    assert len(swallowed) == 1
    assert swallowed[0]["line"] == 14
    assert swallowed[0]["confidence"] == "high"
    assert "re-raise" in swallowed[0]["message"]
    assert len(result["task_sites"]) == 1
    assert any(item["target"] == "task" for item in result["awaits"])
    assert result["async_functions"] == ["child", "delayed_cleanup", "parent", "re_raise", "swallowed"]


def test_scan_reports_syntax_diagnostic_and_keeps_valid_results():
    root = Path(__file__).parent / "fixtures"
    result = scan_paths([root])
    assert len(result["results"]) == 2
    assert result["diagnostics"][0]["message"].startswith("syntax error:")
    assert result["diagnostics"][0]["line"] == 1


def test_shield_and_broad_handler_are_classified():
    result = analyze_source("""import asyncio
async def run():
    try:
        await asyncio.shield(work())
    except BaseException:
        pass
""")
    kinds = {item["kind"] for item in result["findings"]}
    assert "swallowed" in kinds
    assert "deferred" in kinds
