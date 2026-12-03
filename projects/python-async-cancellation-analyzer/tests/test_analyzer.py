from pathlib import Path

from cancel_analyzer import analyze_source, scan_paths


def test_cancellation_handling_and_task_extraction():
    fixture = Path(__file__).parent / "fixtures" / "paths.py"
    result = analyze_source(fixture.read_text(), str(fixture))
    swallowed = [item for item in result["findings"] if item["kind"] == "swallowed"]
    assert len(swallowed) == 1
    assert swallowed[0]["line"] == 14
    assert swallowed[0]["column"] == 4
    assert swallowed[0]["confidence"] == "high"
    assert "re-raise" in swallowed[0]["message"]
    assert len(result["task_sites"]) == 1
    assert result["task_sites"][0]["target"] == "child"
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


def test_cancellation_conversion_and_baseexception_semantics():
    result = analyze_source("""import asyncio
async def converted():
    try:
        await work()
    except asyncio.CancelledError:
        raise RuntimeError("lost cancellation")

async def catches_exception_only():
    try:
        await work()
    except Exception:
        pass

async def catches_baseexception():
    try:
        await work()
    except BaseException:
        pass
""")

    converted = [item for item in result["findings"] if item["kind"] == "converted"]
    assert len(converted) == 1
    assert converted[0]["line"] == 6
    assert converted[0]["confidence"] == "high"

    swallowed = [item for item in result["findings"] if item["kind"] == "swallowed"]
    assert len(swallowed) == 1
    assert swallowed[0]["line"] == 17


def test_finally_cleanup_and_direct_shield_defer_cancellation():
    result = analyze_source("""import asyncio
async def cleanup():
    try:
        await work()
    finally:
        await close_resource()

async def shielded():
    await asyncio.shield(work())
""")

    deferred = [item for item in result["findings"] if item["kind"] == "deferred"]
    assert any(item["line"] == 6 for item in deferred)
    assert any(item["line"] == 9 for item in deferred)
    cleanup = next(item for item in deferred if item["line"] == 6)
    assert cleanup["confidence"] == "medium"
    assert [item["kind"] for item in cleanup["path"]] == [
        "await",
        "finally",
        "cleanup-await",
    ]


def test_task_boundary_propagates_child_cancellation_swallowing():
    result = analyze_source("""import asyncio
async def child():
    try:
        await work()
    except asyncio.CancelledError:
        return

async def parent():
    task = asyncio.create_task(child())
    await task
""")

    propagated = [
        item
        for item in result["findings"]
        if item["kind"] == "swallowed" and item["line"] == 10
    ]
    assert len(propagated) == 1
    assert propagated[0]["confidence"] in {"medium", "high"}


def test_conditional_reraise_aliases_and_nested_function_scope():
    result = analyze_source("""import asyncio
from asyncio import CancelledError as CE
async def conditional(flag):
    try:
        await work()
    except CE:
        if flag:
            record()
        raise

async def outer():
    async def helper():
        await asyncio.shield(work())
    await helper()
""")

    assert not any(item["kind"] == "swallowed" for item in result["findings"])
    assert result["cancellation_handlers"] == [
        {"line": 6, "type": "CE", "explicit": True}
    ]
    deferred_lines = [
        item["line"] for item in result["findings"] if item["kind"] == "deferred"
    ]
    assert deferred_lines == [13, 14]


def test_unmodeled_loop_has_source_diagnostic():
    result = analyze_source("""async def run():
    while waiting():
        await work()
""")

    assert result["diagnostics"] == [
        {
            "line": 2,
            "column": 4,
            "message": "loop control flow is not modeled",
        }
    ]
