import json
from pathlib import Path

from sql_migration_risk_planner.cli import compare
from sql_migration_risk_planner.planner import analyze, parse_ddl


FIXTURES = Path(__file__).parents[1] / "fixtures"


def test_supported_operations_and_risk_are_normalized():
    plan = analyze("ALTER TABLE t ADD COLUMN x text; CREATE INDEX CONCURRENTLY i ON t (x)")
    assert [item["kind"] for item in plan["operations"]] == ["column_add", "index_create_concurrently"]
    assert plan["phases"][1]["risk"]["transactional"] is False
    assert analyze("ALTER TABLE t ALTER COLUMN x TYPE bigint") ["summary"]["risk"] == "high"


def test_unsupported_and_malformed_sql_are_findings():
    unsupported = analyze((FIXTURES / "unsupported.sql").read_text())
    malformed = analyze((FIXTURES / "malformed.sql").read_text())
    assert unsupported["findings"][0]["code"] == "UNSUPPORTED_DDL"
    assert malformed["findings"][0]["code"] == "MALFORMED_SQL"


def test_schema_diff_and_json_output_are_deterministic():
    before = "CREATE TABLE t (id bigint, old_name text)"
    after = "CREATE TABLE t (id bigint, new_name text)"
    expected = [{"kind": "column_added", "table": "t", "column": "new_name"},
                {"kind": "column_removed", "table": "t", "column": "old_name"}]
    assert compare(before, after)["schema_diff"] == expected
    plan = analyze("ALTER TABLE t ADD COLUMN x text")
    assert json.dumps(plan, sort_keys=True) == json.dumps(analyze("ALTER TABLE t ADD COLUMN x text"), sort_keys=True)
    assert parse_ddl("ALTER TABLE t ADD COLUMN x text")[1] == []


def test_schema_comparison_covers_supported_objects_and_ordered_phases():
    before = "CREATE TABLE t (id bigint, label text, CONSTRAINT uq UNIQUE (label)); CREATE INDEX ix_old ON t (id)"
    after = "CREATE TABLE t (id integer, extra text, CONSTRAINT fk FOREIGN KEY (id) REFERENCES p(id)); CREATE INDEX CONCURRENTLY ix_new ON t (id)"
    result = compare(before, after)
    kinds = {item["kind"] for item in result["schema_diff"]}
    assert kinds == {"column_added", "column_removed", "column_type_changed", "index_added", "index_removed", "constraint_added", "constraint_removed"}
    assert [phase["order"] for phase in result["phases"]] == list(range(1, len(kinds) + 1))
    assert [phase["name"] for phase in result["phases"]] == ["expand", "contract", "backfill_or_rewrite", "validate", "contract", "index_build", "contract"]
    assert all(finding["code"].startswith("SCHEMA_") for finding in result["findings"])
