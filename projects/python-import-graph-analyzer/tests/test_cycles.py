from pathlib import Path

from python_import_graph import ImportGraph, ResolverConfig


def put(root: Path, name: str, source: str) -> None:
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(source, encoding="utf-8")


def test_guarded_namespace_cycle_and_deterministic_shortest_path(tmp_path: Path) -> None:
    root = tmp_path / "src"
    put(root, "pkg/a.py", "from . import b\nfrom typing import TYPE_CHECKING\n"
                            "if TYPE_CHECKING:\n    from .types import T\n"
                            "try:\n    from . import optional\nexcept ImportError:\n    pass\n"
                            "def later():\n    from . import b\n")
    put(root, "pkg/b.py", "import pkg.a\n")
    put(root, "pkg/types.py", "from namespace.leaf import Value\n")
    put(root, "namespace/leaf.py", "Value = 1\n")
    put(root, "pkg/optional.py", "VALUE = 1\n")
    put(root, "loose.py", "VALUE = 1\n")

    first = ImportGraph(ResolverConfig((root,)))
    first.build()
    second = ImportGraph(ResolverConfig((root,)))
    second.build()
    report = first.summary()
    assert report["cycles"] == second.summary()["cycles"]
    cycle = next(component for component in report["cycles"] if len(component) == 2)
    assert report["cycle_paths"][report["cycles"].index(cycle)] == [
        str((root / "pkg/a.py").resolve()), str((root / "pkg/b.py").resolve()),
        str((root / "pkg/a.py").resolve()),
    ]
    imports = report["imports"][str((root / "pkg/a.py").resolve())]
    assert {item["guard"] for item in imports} >= {"eager", "type-checking", "import-error"}
    assert any(item["scope"] == "function" for item in imports)
    assert any(item["code"] == "namespace-package" for item in report["diagnostics"])
    assert report["import_chains"]
