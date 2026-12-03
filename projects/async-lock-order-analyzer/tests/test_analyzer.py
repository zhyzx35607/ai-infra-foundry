import json
from pathlib import Path

from fixtures import ACYCLIC, DIRECT_CYCLE, DYNAMIC, HELPER_CYCLE

from async_lock_analyzer.analyzer import analyze_paths


def test_configured_aliases_unify_lock_identities(tmp_path: Path):
    (tmp_path / "alias.py").write_text("""
async def first(a, b):
    async with a:
        async with b: pass
async def second(a, b):
    async with b:
        async with a: pass
""")
    report = analyze_paths([tmp_path], aliases={"a": "shared", "b": "other"})
    assert next(cycle for cycle in report["cycles"] if cycle["locks"] == ["other", "shared"])


def test_limits_and_unresolved_call_diagnostics(tmp_path: Path):
    (tmp_path / "tree.py").write_text("""
async def inner(a, b):
    async with a:
        async with b: pass
async def outer(a, b):
    await inner(a, b)
    await plugin_call(a)
""")
    report = analyze_paths([tmp_path], max_depth=0)
    assert any(issue["kind"] == "call_depth_limit" for issue in report["unsupported"])
    assert any("unresolved call plugin_call" in issue["detail"] for issue in report["unsupported"])
    large = tmp_path / "large.py"
    large.write_text("#" + "x" * 100)
    limited = analyze_paths([large], max_bytes=10)
    assert limited["unsupported"][0]["kind"] == "file_too_large"
    (tmp_path / "second.py").write_text("async def f(): pass\n")
    traversal_limited = analyze_paths([tmp_path], max_files=1)
    assert any(issue["kind"] == "file_limit" for issue in traversal_limited["unsupported"])


def test_acquire_aliases_constructor_aliases_and_all_helper_paths(tmp_path: Path):
    (tmp_path / "paths.py").write_text("""
import asyncio
async def helper(a, b, choose):
    if choose:
        async with a:
            async with b: pass
    else:
        async with b:
            async with a: pass
async def acquired(lock, other):
    alias = lock
    await alias.acquire()
    async with other: pass
async def constructed(other):
    fresh = asyncio.Lock()
    async with fresh:
        async with other: pass
async def caller(a, b, choose):
    await helper(a, b, choose)
""")
    report = analyze_paths([tmp_path])
    caller_paths = [row["locks"] for row in report["acquisition_paths"]
                    if row["function"].startswith("caller")]
    assert ["a", "b"] in caller_paths and ["b", "a"] in caller_paths
    assert any(edge["before"] == "lock" and edge["after"] == "other" for edge in report["edges"])
    constructor_ids = [edge["before"] for edge in report["edges"] if edge["before"].startswith("lock@")]
    assert constructor_ids and len(set(constructor_ids)) == 1


def test_reports_direct_and_acyclic_orders_with_stable_locations(tmp_path: Path):
    (tmp_path / "locks.py").write_text('''
async def first(a, b):
    async with a:
        async with b:
            pass
async def second(a, b):
    async with b:
        async with a:
            pass
async def safe(c, d):
    async with c:
        async with d:
            pass
''')
    report = analyze_paths([tmp_path])
    assert report["cycles"][0]["locks"] == ["a", "b"]
    assert {(edge["before"], edge["after"]) for edge in report["edges"]} == {
        ("a", "b"), ("b", "a"), ("c", "d")}
    assert report == analyze_paths([tmp_path])
    assert report["cycles"][0]["edges"][0]["source"]["line"] > 0


def test_helper_summary_and_dynamic_acquire_are_reported(tmp_path: Path):
    (tmp_path / "helpers.py").write_text('''
async def take(pair):
    async with pair[0]:
        async with pair[1]:
            pass
async def caller(a, b):
    await take((a, b))
async def dynamic(lock):
    await getattr(lock, "acquire")()
''')
    report = analyze_paths([tmp_path])
    # Tuple argument mapping cannot safely bind a helper's aggregate parameter.
    assert report["unsupported"]
    assert any(item["kind"] == "unsupported_syntax" for item in report["unsupported"])


def test_json_cli_output_is_parseable(tmp_path: Path, capsys):
    from async_lock_analyzer.cli import main
    source = tmp_path / "sample.py"
    source.write_text("async def f(a, b):\n async with a:\n  async with b: pass\n")
    assert main(["--format", "json", str(source)]) == 0
    assert json.loads(capsys.readouterr().out)["edges"][0]["before"] == "a"


def test_fixture_scenarios(tmp_path: Path):
    for name, source in (("acyclic", ACYCLIC), ("direct", DIRECT_CYCLE),
                         ("helper", HELPER_CYCLE), ("dynamic", DYNAMIC)):
        (tmp_path / f"{name}.py").write_text(source)
    report = analyze_paths([tmp_path])
    assert any(cycle["locks"] == ["a", "b"] for cycle in report["cycles"])
    assert any(item["kind"] == "unsupported_syntax" for item in report["unsupported"])
    assert report == analyze_paths([tmp_path])


def test_branch_paths_and_helper_call_are_reported(tmp_path: Path):
    (tmp_path / "paths.py").write_text('''
async def take(a, b):
    async with a:
        async with b: pass
async def caller(a, b, choose):
    if choose:
        await take(a, b)
    else:
        async with b:
            async with a: pass
''')
    report = analyze_paths([tmp_path])
    caller_paths = [path["locks"] for path in report["acquisition_paths"]
                    if path["function"].startswith("caller")]
    assert ["a", "b"] in caller_paths
    assert ["b", "a"] in caller_paths
    cycle = next(cycle for cycle in report["cycles"] if cycle["locks"] == ["a", "b"])
    assert any("caller" in explanation for explanation in cycle["paths"])


def test_assignment_aliases_follow_statement_order(tmp_path: Path):
    (tmp_path / "aliases.py").write_text('''
async def first(lock, other):
    alias = lock
    async with alias:
        async with other: pass
    alias = object()
    async with alias:
        async with other: pass
''')
    report = analyze_paths([tmp_path])
    assert any(edge["before"] == "lock" and edge["after"] == "other" for edge in report["edges"])
    assert any(issue["kind"] == "unsupported_syntax" for issue in report["unsupported"])


def test_cli_reports_cycle_and_file_size_limit(tmp_path: Path, capsys):
    from async_lock_analyzer.cli import main
    cycle = tmp_path / "cycle.py"
    cycle.write_text('''
async def first(a, b):
    async with a:
        async with b: pass
async def second(a, b):
    async with b:
        async with a: pass
''')
    result = main(["--format", "json", "--max-depth", "0", str(cycle)])
    report = json.loads(capsys.readouterr().out)
    assert result == 1
    assert report["cycles"][0]["edges"][0]["source"]["line"] > 0
    large = tmp_path / "large.py"
    large.write_text("#" + "x" * 128)
    assert main(["--format", "json", "--max-bytes", "80", str(large)]) == 0
    limited = json.loads(capsys.readouterr().out)
    assert any(issue["kind"] == "file_too_large" for issue in limited["unsupported"])
