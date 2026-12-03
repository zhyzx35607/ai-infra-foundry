from __future__ import annotations

import json

from python_import_profiler.cli import main
from python_import_profiler.report import _topological_order


def test_project_profile_attributes_delays_edges_repeats_and_audit_events(tmp_path, capsys):
    package = tmp_path / "synthetic_app"
    package.mkdir()
    (package / "__init__.py").write_text("", encoding="utf-8")
    (package / "entry.py").write_text(
        "from . import shared\nimport time\ntime.sleep(0.03)\n",
        encoding="utf-8",
    )
    (package / "shared.py").write_text(
        "from . import leaf\nimport time\ntime.sleep(0.02)\n",
        encoding="utf-8",
    )
    (package / "leaf.py").write_text(
        "import time\nfrom pathlib import Path\ntime.sleep(0.01)\n"
        "Path(__file__).with_name('effect.txt').write_text('done')\n"
        "for index in range(12):\n"
        "    Path(__file__).with_name(f'effect-{index}.txt').write_text('done')\n",
        encoding="utf-8",
    )

    assert main([
        "--project-root", str(tmp_path), "--repeats", "2", "--timeout", "5",
        "--audit-limit", "10",
    ]) == 0
    report = json.loads(capsys.readouterr().out)
    modules = {row["module"]: row for row in report["modules"]}
    assert report["schema"] == "python-import-profiler/v1"
    assert report["targets"] == [
        "synthetic_app", "synthetic_app.entry", "synthetic_app.leaf", "synthetic_app.shared"
    ]
    assert report["target_timings"]
    assert report["metadata"]["isolation"]["hash_seed"] == 0
    assert modules["synthetic_app.entry"]["self_total_us"] >= 50_000
    assert modules["synthetic_app.shared"]["self_total_us"] >= 30_000
    assert modules["synthetic_app.leaf"]["self_total_us"] >= 10_000
    assert modules["synthetic_app.entry"]["sample_count"] == 2
    assert modules["synthetic_app.entry"]["repeat_self_us"] > 0

    edges = {(edge["importer"], edge["imported"]) for edge in report["edges"]}
    assert ("synthetic_app.entry", "synthetic_app.shared") in edges
    assert ("synthetic_app.shared", "synthetic_app.leaf") in edges
    order = report["topological_order"]
    assert order.index("synthetic_app.leaf") < order.index("synthetic_app.shared")
    assert order.index("synthetic_app.shared") < order.index("synthetic_app.entry")
    assert any(row["cached_calls"] for row in report["repeated_imports"])
    assert any(event.get("path", "").endswith("synthetic_app/effect.txt")
               for event in report["side_effects"])
    leaf_sample = next(sample for sample in report["samples"] if sample["target"] == "synthetic_app.leaf")
    assert leaf_sample["audit"]["limit"] == 10
    assert len(leaf_sample["audit"]["events"]) <= 10
    assert leaf_sample["audit"]["omitted"] > 0
    assert report["packages"]
    encoded = json.dumps(report, sort_keys=True, separators=(",", ":"))
    assert json.dumps(json.loads(encoded), sort_keys=True, separators=(",", ":")) == encoded


def test_module_list_captures_timeout_import_exception_and_process_exit(tmp_path, capsys):
    package = tmp_path / "synthetic_failures"
    package.mkdir()
    (package / "__init__.py").write_text("", encoding="utf-8")
    (package / "slow.py").write_text(
        "import time\ntime.sleep(2)\n", encoding="utf-8"
    )
    (package / "raises.py").write_text(
        "raise RuntimeError('synthetic import failure')\n", encoding="utf-8"
    )
    (package / "crashes.py").write_text(
        "import os\nos._exit(17)\n", encoding="utf-8"
    )

    assert main([
        "--module", "synthetic_failures.slow",
        "--module", "synthetic_failures.raises",
        "--module", "synthetic_failures.crashes",
        "--path", str(tmp_path), "--repeats", "1", "--timeout", "0.5",
    ]) == 0
    report = json.loads(capsys.readouterr().out)
    samples = {sample["target"]: sample for sample in report["samples"]}
    assert samples["synthetic_failures.slow"]["status"] == "timeout"
    assert samples["synthetic_failures.slow"]["error"]["type"] == "TimeoutExpired"
    assert samples["synthetic_failures.raises"]["status"] == "import_error"
    assert samples["synthetic_failures.raises"]["error"]["type"] == "RuntimeError"
    assert samples["synthetic_failures.crashes"]["status"] == "subprocess_error"
    assert samples["synthetic_failures.crashes"]["returncode"] == 17
    assert report["schema"] == "python-import-profiler/v1"


def test_topological_report_orders_dependencies_and_condenses_cycles():
    nodes = {"pkg.consumer", "pkg.a", "pkg.b", "pkg.leaf"}
    dependencies = {
        "pkg.consumer": {"pkg.b"},
        "pkg.a": {"pkg.b"},
        "pkg.b": {"pkg.a", "pkg.leaf"},
    }

    order, cycles = _topological_order(nodes, dependencies)

    assert cycles == [["pkg.a", "pkg.b"]]
    assert order.index("pkg.leaf") < order.index("pkg.a")
    assert order.index("pkg.b") < order.index("pkg.consumer")
    assert order == _topological_order(nodes, dependencies)[0]
