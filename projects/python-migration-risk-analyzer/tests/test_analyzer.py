import json

from python_migration_risk_analyzer.analyzer import analyze
from python_migration_risk_analyzer.parser import discover


def test_reports_cycle_heads_and_destructive_locations(tmp_path):
    files = {
        "a.py": "revision = 'a'\ndown_revision = 'b'\n",
        "b.py": "revision = 'b'\ndown_revision = 'a'\n",
        "c.py": "revision = 'c'\ndown_revision = None\n\noperations.drop_table('users')\n",
        "d.py": "revision = 'd'\ndown_revision = None\n",
    }
    for name, content in files.items():
        (tmp_path / name).write_text(content)
    migrations, diagnostics = discover(tmp_path)
    result = analyze(migrations, diagnostics)
    findings = result["findings"]
    assert [(item["code"], item["location"]["file"], item["location"]["line"])
            for item in findings if item["code"] in {"MIGRATION_CYCLE", "DIVERGENT_HEAD", "DESTRUCTIVE_OPERATION"}] == [
                ("MIGRATION_CYCLE", "a.py", 1), ("MIGRATION_CYCLE", "b.py", 1),
                ("DIVERGENT_HEAD", "c.py", 1), ("DESTRUCTIVE_OPERATION", "c.py", 4),
                ("DIVERGENT_HEAD", "d.py", 1),
            ]
    assert json.dumps(result, sort_keys=True) == json.dumps(analyze(migrations, diagnostics), sort_keys=True)


def test_missing_parent_and_unrecognized_calls_are_not_guessed(tmp_path):
    path = tmp_path / "migration.py"
    path.write_text("revision = 'r2'\ndown_revision = 'absent'\ncustom.drop_everything()\n")
    migrations, diagnostics = discover(tmp_path)
    result = analyze(migrations, diagnostics)
    assert [(item["code"], item["location"]["line"]) for item in result["findings"]] == [
        ("MISSING_PARENT", 1),
    ]
