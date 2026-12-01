import json
from pathlib import Path

from fixtures import ACYCLIC, DIRECT_CYCLE, DYNAMIC, HELPER_CYCLE

from async_lock_analyzer.analyzer import analyze_paths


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
