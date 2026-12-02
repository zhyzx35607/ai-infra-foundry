import json

from python_import_auditor import analyze


def test_relative_namespace_shadow_and_ambiguity(tmp_path):
    src = tmp_path / "src"
    dep1, dep2 = tmp_path / "dep1", tmp_path / "dep2"
    (src / "pkg" / "sub").mkdir(parents=True)
    (src / "pkg" / "__init__.py").write_text("from .sub import thing\n")
    (src / "pkg" / "sub" / "mod.py").write_text("from .. import value\nimport json\nimport duplicate\n")
    (src / "json.py").write_text("")
    (dep1 / "pkg" / "sub").mkdir(parents=True)
    (dep1 / "pkg" / "sub" / "nsmod.py").write_text("")
    (src / "pkg" / "sub" / "mod.py").write_text("from .. import value\nimport json\nimport duplicate\nimport pkg.sub.nsmod\n")
    for root in (dep1, dep2):
        (root / "duplicate").mkdir(parents=True)
        (root / "duplicate" / "item.py").write_text("")
    result = analyze([str(src)], [str(dep1), str(dep2)])
    kinds = [finding["kind"] for finding in result["findings"]]
    assert "stdlib_shadow" in kinds
    assert "ambiguous" in kinds
    assert any(f["kind"] == "unresolved" for f in result["findings"])
    assert any("namespace" in evidence for f in result["findings"]
               for candidate in f.get("candidates", []) for evidence in candidate["evidence"])


def test_syntax_and_bounded_stable_output(tmp_path):
    root = tmp_path / "src"
    root.mkdir()
    (root / "bad.py").write_text("import (\n")
    (root / "a.py").write_text("import missing\n")
    (root / "b.py").write_text("import another_missing\n")
    first = analyze([str(root)], max_files=2)
    second = analyze([str(root)], max_files=2)
    assert json.dumps(first, sort_keys=True) == json.dumps(second, sort_keys=True)
    assert first["truncated"]
    assert first["files_scanned"] == 2
    syntax = analyze([str(root)], max_files=3)
    assert any(f["kind"] == "syntax_error" for f in syntax["findings"])
