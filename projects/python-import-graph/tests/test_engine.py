import json
import subprocess
import sys
from pathlib import Path

from python_import_graph import ImportGraph, ResolverConfig


def put(root: Path, name: str, source: str) -> Path:
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(source, encoding="utf-8")
    return path


def test_incremental_update_matches_rebuild_and_skips_unaffected(tmp_path: Path) -> None:
    root = tmp_path / "src"
    a = put(root, "pkg/a.py", "VALUE = 1\n")
    b = put(root, "pkg/b.py", "from . import a\n")
    c = put(root, "pkg/c.py", "from pkg import b\n")
    other = put(root, "other.py", "VALUE = 2\n")
    config = ResolverConfig((root,))
    graph = ImportGraph(config)
    graph.build()
    assert len(graph.scanned_paths) == 4

    a.write_text("VALUE = 3\n", encoding="utf-8")
    invalidated = graph.update([a])
    assert graph.scanned_paths == [str(a.resolve())]
    assert invalidated == {str(a.resolve()), str(b.resolve()), str(c.resolve())}

    rebuilt = ImportGraph(config)
    rebuilt.build()
    assert graph.edges == rebuilt.edges
    assert graph.summary()["diagnostics"] == rebuilt.summary()["diagnostics"]
    assert str(other.resolve()) not in invalidated


def test_namespace_dynamic_and_ambiguous_resolution(tmp_path: Path) -> None:
    one, two, app = tmp_path / "one", tmp_path / "two", tmp_path / "app"
    put(one, "space/leaf.py", "X = 1\n")
    put(one, "dup.py", "X = 2\n")
    put(two, "dup.py", "X = 3\n")
    put(
        app,
        "main.py",
        "from space import leaf\nimport dup\nimport importlib\nimportlib.import_module(name)\n",
    )
    graph = ImportGraph(ResolverConfig((one, two, app)))
    graph.build()
    codes = {d["code"] for d in graph.diagnostics}
    assert "namespace-package" in codes
    assert "ambiguous" in codes
    assert "dynamic-unresolved" in codes
    assert len(graph.edges[str((app / "main.py").resolve())]) == 1


def test_file_limit_and_failed_incremental_parse_remove_stale_record(tmp_path: Path) -> None:
    root = tmp_path / "src"
    first = put(root, "a.py", "import b\n")
    put(root, "b.py", "VALUE = 1\n")
    graph = ImportGraph(ResolverConfig((root,), max_files=1))

    graph.build()
    first_path = str(first.resolve())
    assert list(graph.records) == [first_path]
    assert any(item["code"] == "file-limit" for item in graph.diagnostics)

    second_path = str((root / "b.py").resolve())
    graph.update([root / "b.py"])
    assert second_path not in graph.records
    assert any(item["code"] == "file-limit" for item in graph.diagnostics)

    first.write_text("if :\n", encoding="utf-8")
    graph.update([first])
    assert first_path not in graph.records
    assert graph.edges == {}
    assert any(item["code"] == "parse-error" for item in graph.diagnostics)


def test_cli_reports_stable_cycles_impact_and_path_diagnostics(tmp_path: Path) -> None:
    root = tmp_path / "src"
    second_root = tmp_path / "extra"
    a = put(root, "pkg/a.py", 'from . import b\nraise RuntimeError("never execute")\n')
    b = put(root, "pkg/b.py", "from . import a\n")
    client = put(root, "pkg/client.py", "from pkg import a\n")
    namespace_leaf = put(root, "ns/leaf.py", "VALUE = 1\n")
    put(root, "dup.py", "VALUE = 1\n")
    first_duplicate = put(second_root, "dup.py", "VALUE = 2\n")
    put(
        root,
        "app.py",
        "# unresolved import follows\nfrom missing import module\nfrom ns import leaf\nimport dup\n",
    )

    project = Path(__file__).resolve().parents[1]
    command = [
        sys.executable,
        "-m",
        "python_import_graph",
        str(root),
        str(second_root),
        "--impact",
        str(a),
    ]
    first = subprocess.run(command, cwd=project, check=True, capture_output=True, text=True)
    second = subprocess.run(command, cwd=project, check=True, capture_output=True, text=True)
    assert first.stdout == second.stdout

    first_policy = subprocess.run(
        [*command, "--ambiguous", "first"],
        cwd=project,
        check=True,
        capture_output=True,
        text=True,
    )

    output = json.loads(first.stdout)
    a_path, b_path, client_path = [str(path.resolve()) for path in (a, b, client)]
    assert output["cycles"] == [[a_path, b_path]]
    assert output["impact"] == sorted((a_path, b_path, client_path))
    app_path = str((root / "app.py").resolve())
    namespace_path = str(namespace_leaf.resolve())
    assert output["dependencies"][app_path] == [namespace_path]
    diagnostic = next(item for item in output["diagnostics"] if item["code"] == "unresolved")
    assert diagnostic["source"] == app_path
    assert diagnostic["line"] == 2
    assert diagnostic["import"] == "missing"
    codes = {item["code"] for item in output["diagnostics"]}
    assert {"namespace-package", "ambiguous"}.issubset(codes)
    ambiguous = next(item for item in output["diagnostics"] if item["code"] == "ambiguous")
    assert ambiguous["source"] == app_path
    assert ambiguous["line"] == 4
    assert first_duplicate.resolve().as_posix() in ambiguous["message"]
    first_output = json.loads(first_policy.stdout)
    assert first_output["dependencies"][app_path] == sorted(
        (namespace_path, str(first_duplicate.resolve()))
    )
