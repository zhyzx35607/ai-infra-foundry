import json
import subprocess
import sys
from pathlib import Path

from python_import_boundary import analyze


def test_relative_imports_cycles_unresolved_and_layer_rules(tmp_path: Path) -> None:
    (tmp_path / "app").mkdir()
    (tmp_path / "domain").mkdir()
    (tmp_path / "infra").mkdir()
    (tmp_path / "app" / "__init__.py").write_text("from . import entry\n")
    (tmp_path / "app" / "entry.py").write_text(
        "from domain import model\nimport infra.store\nimport missing_package\n"
    )
    (tmp_path / "domain" / "__init__.py").write_text("from . import model\n")
    (tmp_path / "domain" / "model.py").write_text("from app import entry\n")
    (tmp_path / "infra" / "store.py").write_text("VALUE = 1\n")
    result = analyze(tmp_path, config={
        "layers": {"app": "presentation", "domain": "domain", "infra": "infrastructure"},
        "deny": [{"from": "presentation", "to": "infrastructure"}],
        "allow": [{"from": "presentation", "to": "domain"}],
    })
    assert {tuple(edge[key] for key in ("from", "to")) for edge in result["edges"]} >= {
        ("app", "app.entry"), ("app.entry", "domain.model"), ("app.entry", "infra.store"),
        ("domain", "domain.model"), ("domain.model", "app.entry")}
    assert result["cycles"]
    assert result["cycles"][0]["path"][0] == result["cycles"][0]["path"][-1]
    assert result["summary"]["unresolved_count"] == 1
    assert {(item["from"], item["to"]) for item in result["violations"]} == {
        ("app", "app.entry"), ("app.entry", "infra.store")}


def test_type_checking_imports_are_opt_in(tmp_path: Path) -> None:
    (tmp_path / "client.py").write_text(
        "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    import contract\n"
    )
    (tmp_path / "contract.py").write_text("VALUE = 1\n")
    assert not analyze(tmp_path)["edges"]
    edge = analyze(tmp_path, include_type_checking=True)["edges"][0]
    assert edge["to"] == "contract" and edge["type_only"] is True


def test_cli_json_is_deterministic_and_violations_fail(tmp_path: Path) -> None:
    (tmp_path / "api.py").write_text("import storage\n")
    (tmp_path / "storage.py").write_text("VALUE = 1\n")
    config = tmp_path / "rules.json"
    config.write_text(json.dumps({"layers": {"api": "api", "storage": "storage"},
                                 "deny": [{"from": "api", "to": "storage"}]}))
    project = Path(__file__).resolve().parents[1]
    outputs = []
    statuses = []
    for _ in range(2):
        run = subprocess.run([sys.executable, "-m", "python_import_boundary", str(tmp_path),
                              "--config", str(config)], check=False, cwd=project,
                             capture_output=True, text=True)
        outputs.append(run.stdout)
        statuses.append(run.returncode)
    assert outputs[0] == outputs[1]
    assert statuses == [1, 1]
    assert json.loads(outputs[0])["summary"]["violation_count"] == 1
