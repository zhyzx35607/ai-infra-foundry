import json
import sqlite3
import tempfile
import unittest
from pathlib import Path

from cdc_materializer.engine import (
    Engine,
    GapError,
    ReplayConflictError,
    StagingLimitError,
    ValidationError,
)


def record(kind, partition="p", txid="t1", **fields):
    return {
        "version": 1,
        "type": kind,
        "partition": partition,
        "txid": txid,
        **fields,
    }


class EngineTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.db = Path(self.tmp.name) / "materialized.sqlite"
        with sqlite3.connect(self.db) as connection:
            connection.execute("CREATE TABLE items (id TEXT PRIMARY KEY, value TEXT)")

    def tearDown(self):
        self.tmp.cleanup()

    def apply_tx(self, engine, offset, txid, operations):
        records = [record("begin", offset=offset, txid=txid)]
        records.extend(record(kind, txid=txid, **fields) for kind, fields in operations)
        records.append(record("commit", txid=txid))
        for item in records:
            engine.apply_record(item)
        return records

    def rows(self):
        with sqlite3.connect(self.db) as connection:
            return connection.execute("SELECT id, value FROM items ORDER BY id").fetchall()

    def test_complete_transactions_apply_and_advance_offsets(self):
        engine = Engine(self.db)
        tx1 = self.apply_tx(
            engine,
            1,
            "t1",
            [
                ("insert", {"table": "items", "values": {"id": "a", "value": "new"}}),
                (
                    "update",
                    {
                        "table": "items",
                        "set": {"value": "paid"},
                        "where": {"id": "a"},
                    },
                ),
            ],
        )
        self.assertEqual(self.rows(), [("a", "paid")])
        self.assertEqual(engine.inspect()["offsets"], {"p": 1})

        self.apply_tx(
            engine,
            2,
            "t2",
            [("delete", {"table": "items", "where": {"id": "a"}})],
        )
        self.assertEqual(self.rows(), [])
        self.assertEqual(engine.inspect()["offsets"], {"p": 2})
        self.assertEqual(tx1[-1]["type"], "commit")

    def test_partitions_advance_independently_and_values_are_bound(self):
        engine = Engine(self.db)
        engine.apply_record(record("begin", partition="p", offset=1, txid="p1"))
        engine.apply_record(record("begin", partition="q", offset=1, txid="q1"))
        engine.apply_record(
            record(
                "insert",
                partition="q",
                txid="q1",
                table="items",
                values={"id": "a", "value": "x'); DROP TABLE items; --"},
            )
        )
        engine.apply_record(
            record(
                "insert",
                partition="p",
                txid="p1",
                table="items",
                values={"id": "b", "value": "untouched"},
            )
        )
        engine.apply_record(record("commit", partition="p", txid="p1"))
        engine.apply_record(record("commit", partition="q", txid="q1"))
        self.assertEqual(engine.inspect()["offsets"], {"p": 1, "q": 1})
        self.assertEqual(
            self.rows(),
            [("a", "x'); DROP TABLE items; --"), ("b", "untouched")],
        )

        self.apply_tx(
            engine,
            2,
            "p2",
            [
                (
                    "update",
                    {
                        "table": "items",
                        "set": {"value": "changed"},
                        "where": {"id": "a' OR 1=1 --"},
                    },
                )
            ],
        )
        self.assertEqual(self.rows()[0][1], "x'); DROP TABLE items; --")

    def test_incomplete_transaction_survives_restart_without_visible_rows(self):
        engine = Engine(self.db, max_staged_bytes=4096)
        engine.apply_record(record("begin", offset=1, txid="pending"))
        engine.apply_jsonl_line(
            json.dumps(
                record(
                    "insert",
                    txid="pending",
                    table="items",
                    values={"id": "a", "value": "not-yet-visible"},
                )
            )
        )
        self.assertEqual(self.rows(), [])

        restarted = Engine(self.db, max_staged_bytes=4096)
        self.assertEqual(restarted.resume()["staged"][0]["txid"], "pending")
        restarted.apply_record(record("commit", txid="pending"))
        self.assertEqual(self.rows(), [("a", "not-yet-visible")])
        self.assertEqual(restarted.inspect()["offsets"], {"p": 1})

    def test_replay_suppression_conflict_and_gap(self):
        engine = Engine(self.db)
        transaction = self.apply_tx(
            engine,
            1,
            "stable",
            [("insert", {"table": "items", "values": {"id": "a", "value": "one"}})],
        )
        rows_before = self.rows()
        replay_results = [engine.apply_record(item) for item in transaction]
        self.assertEqual(self.rows(), rows_before)
        self.assertEqual(engine.inspect()["offsets"], {"p": 1})
        self.assertEqual(replay_results[-1]["status"], "duplicate")

        changed = list(transaction)
        changed[1] = record(
            "insert",
            txid="stable",
            table="items",
            values={"id": "a", "value": "different"},
        )
        with self.assertRaises(ReplayConflictError):
            for item in changed:
                engine.apply_record(item)
        self.assertEqual(self.rows(), rows_before)
        self.assertEqual(engine.inspect()["offsets"], {"p": 1})

        with self.assertRaises(GapError):
            engine.apply_record(record("begin", partition="q", offset=2, txid="gap"))

    def test_sql_failure_rolls_back_all_rows_and_the_offset(self):
        engine = Engine(self.db)
        self.apply_tx(
            engine,
            1,
            "seed",
            [("insert", {"table": "items", "values": {"id": "a", "value": "stable"}})],
        )
        engine.apply_record(record("begin", offset=2, txid="invalid"))
        engine.apply_record(
            record(
                "insert",
                txid="invalid",
                table="items",
                values={"id": "b", "value": "must roll back"},
            )
        )
        engine.apply_record(
            record(
                "insert",
                txid="invalid",
                table="items",
                values={"id": "a", "value": "duplicate key"},
            )
        )
        with self.assertRaises(sqlite3.IntegrityError):
            engine.apply_record(record("commit", txid="invalid"))
        self.assertEqual(self.rows(), [("a", "stable")])
        self.assertEqual(engine.inspect()["offsets"], {"p": 1})
        self.assertEqual(engine.inspect()["staged"][0]["record_count"], 3)

    def test_staging_limit_and_identifier_validation(self):
        limited = Engine(self.db, max_staged_bytes=1)
        with self.assertRaises(StagingLimitError):
            limited.apply_record(record("begin", offset=1, txid="too-large"))
        self.assertEqual(limited.inspect()["staged"], [])

        engine = Engine(self.db)
        engine.apply_record(record("begin", offset=1, txid="unsafe"))
        with self.assertRaises(ValidationError):
            engine.apply_record(
                record(
                    "insert",
                    txid="unsafe",
                    table="items; DROP TABLE items",
                    values={"id": "x", "value": "x"},
                )
            )
        self.assertEqual(self.rows(), [])
        with sqlite3.connect(self.db) as connection:
            self.assertTrue(
                connection.execute(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'items'"
                ).fetchone()
            )


if __name__ == "__main__":
    unittest.main()
