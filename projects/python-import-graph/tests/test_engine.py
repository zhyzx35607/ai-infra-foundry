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
