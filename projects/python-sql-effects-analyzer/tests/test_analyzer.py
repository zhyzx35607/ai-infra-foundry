import json
import subprocess
import sys
from pathlib import Path

from sql_effects_analyzer import analyze_source

FIXTURES = Path(__file__).parent / "fixtures"


def test_alias_tracking_and_transaction_scope():
    result = analyze_source('''
import sqlite3
db = sqlite3.connect(":memory:")
alias = db
cur = alias.cursor()
cur.execute("INSERT INTO t VALUES (1)")
with db:
    db.execute("UPDATE t SET x=1")
''')
    assert [(item["kind"], item["line"]) for item in result["findings"]] == [
        ("write-outside-transaction", 6)
    ]


def test_fixture_hazards_and_cli_json_is_deterministic():
    command = [sys.executable, "-m", "sql_effects_analyzer", "--format", "json", str(FIXTURES)]
    first = subprocess.run(command, check=False, cwd=FIXTURES.parent.parent, text=True, capture_output=True).stdout
    second = subprocess.run(command, check=False, cwd=FIXTURES.parent.parent, text=True, capture_output=True).stdout
    assert first == second
    report = json.loads(first)
    kinds = {finding["kind"] for finding in report["findings"]}
    assert {"write-outside-transaction", "commit-in-retry", "async-connection-reuse"} <= kinds
    hazard_locations = {
        (finding["kind"], finding["line"])
        for finding in report["findings"]
        if finding["file"].endswith("hazards.py")
    }
    assert {
        ("write-outside-transaction", 8),
        ("commit-in-retry", 15),
        ("async-connection-reuse", 20),
    } <= hazard_locations
    safe = next(result for result in report["results"] if result["file"].endswith("safe.py"))
    assert safe["findings"] == []
