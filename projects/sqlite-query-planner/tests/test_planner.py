import sqlite3

import pytest

from sqlite_query_planner.compare import compare
from sqlite_query_planner.planner import capture, normalize


def test_capture_and_detect_index_to_scan_regression(tmp_path):
    indexed, scan = tmp_path / "indexed.db", tmp_path / "scan.db"
    for path, with_index in ((indexed, True), (scan, False)):
        with sqlite3.connect(path) as db:
            db.execute("CREATE TABLE items(id INTEGER PRIMARY KEY, key TEXT)")
            db.executemany("INSERT INTO items(key) VALUES (?)", [(f"v{i}",) for i in range(1000)])
            if with_index:
                db.execute("CREATE INDEX item_key ON items(key)")
            db.execute("ANALYZE")
    before = capture(indexed, "SELECT * FROM items WHERE key='v3'")
    after = capture(scan, "SELECT * FROM items WHERE key='v3'")
    result = compare(before, after, source="revision.sql:4")
    assert not result["equivalent"]
    assert result["diagnostics"][0]["location"]["table"] == "items"
    assert result["diagnostics"][0]["source"] == "revision.sql:4"
    assert compare(before, capture(indexed, "SELECT * FROM items WHERE key='v3'"))["equivalent"]


def test_normalize_tree_attributes_and_read_only(tmp_path):
    nodes = normalize([(2, 0, 0, "SEARCH items USING COVERING INDEX idx_key (key=?)"),
                       (1, 0, 0, "USE TEMP B-TREE FOR ORDER BY")])
    assert nodes[0].access == "search" and nodes[0].index == "idx_key"
    assert nodes[1].temporary_sort
    with pytest.raises(sqlite3.OperationalError):
        capture(tmp_path / "missing.db", "CREATE TABLE unsafe(id)")
