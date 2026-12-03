from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from cdc_materializer.buffer import BackpressureError, TransactionBuffer
from cdc_materializer.destination import DestinationError, SQLiteDestination
from cdc_materializer.engine import ingest_records
from cdc_materializer.events import EventNormalizationError, normalize_record
from cdc_materializer.verify import generate_records


def event_record(offset: int, kind: str, *, txid: str | None = None, order: int | None = None,
                 op: str | None = None, key=None, after=None, before=None, table="items",
                 event_count=None):
    source = {"partition": {"topic": "changes", "partition": 0}, "offset": {"pos": offset}}
    if kind in ("begin", "end"):
        transaction = {"id": txid}
        if event_count is not None:
            transaction["event_count"] = event_count
        return {"type": kind, "transaction": transaction, "source": source}
    if kind == "tombstone":
        return {"type": "tombstone", "source": source, "key": key}
    payload = {"op": op, "before": before, "after": after, "source": {**source, "table": table}}
    if kind == "row":
        payload["transaction"] = {"id": txid, "total_order": order}
    return {"key": key, "payload": payload}


class MaterializerBehaviorTests(unittest.TestCase):
    def test_composite_key_transaction_and_tombstone_are_distinct(self):
        records = [
            event_record(0, "snapshot", op="r", key={"tenant": 2, "id": 9},
                         after={"tenant": 2, "id": 9, "name": "snapshot"}),
            event_record(1, "tombstone", key={"tenant": 2, "id": 9}),
            event_record(2, "begin", txid="tx-a"),
            event_record(3, "row", txid="tx-a", order=0, op="u",
                         key={"tenant": 2, "id": 9}, after={"name": "updated"}),
            event_record(4, "end", txid="tx-a", event_count=1),
        ]
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parents[1]) as temporary:
            with SQLiteDestination(Path(temporary) / "state.sqlite3") as destination:
                result = ingest_records(records, destination)
                state = destination.inspect()
                self.assertEqual(result.committed_transactions, 1)
                self.assertEqual(state["rows"], [{"table": "items", "key": {"tenant": 2, "id": 9}, "value": {"name": "updated"}}])
                self.assertEqual(state["applied_event_count"], 5)
                self.assertEqual(state["checkpoints"][0]["offset"], {"pos": 4})

    def test_ambiguous_key_and_missing_transaction_order_are_rejected(self):
        with self.assertRaisesRegex(EventNormalizationError, "primary_key"):
            normalize_record({"payload": {"op": "c", "after": {"id": 1}, "source": {
                "partition": {"p": 0}, "offset": {"pos": 1}, "table": "t"}}})
        with self.assertRaisesRegex(EventNormalizationError, "total_order"):
            normalize_record({"key": {"id": 1}, "payload": {"op": "c", "after": {"id": 1},
                "source": {"partition": {"p": 0}, "offset": {"pos": 1}, "table": "t"},
                "transaction": {"id": "tx"}}})

    def test_buffer_spills_in_order_and_rejects_over_limit_without_accepting(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parents[1]) as temporary:
            buffer = TransactionBuffer(max_events=2, max_bytes=10_000,
                                       memory_events=1, spill_path=Path(temporary) / "spill.db")
            first = normalize_record(event_record(0, "row", txid="tx", order=0, op="c",
                                                  key={"id": 1}, after={"id": 1}))
            second = normalize_record(event_record(1, "row", txid="tx", order=1, op="u",
                                                   key={"id": 1}, after={"id": 2}))
            buffer.append(first)
            buffer.append(second)
            self.assertTrue(buffer.spilled)
            with self.assertRaises(BackpressureError):
                buffer.append(second)
            self.assertEqual([event.order for event in buffer.iter_events()], [0, 1])
            self.assertEqual(len(buffer), 2)
            buffer.close()

            disk_limited = TransactionBuffer(
                max_events=3, max_bytes=10_000, max_disk_bytes=1, memory_events=1,
                spill_path=Path(temporary) / "limited.db",
            )
            disk_limited.append(first)
            with self.assertRaisesRegex(BackpressureError, "spill payload limit"):
                disk_limited.append(second)
            self.assertFalse(disk_limited.spilled)
            self.assertEqual(len(disk_limited), 1)
            disk_limited.close()

    def test_incomparable_offset_cannot_replace_checkpoint_or_mutate_rows(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parents[1]) as temporary:
            with SQLiteDestination(Path(temporary) / "state.sqlite3") as destination:
                initial = normalize_record(event_record(
                    0, "snapshot", op="r", key={"id": 1}, after={"id": 1, "name": "first"}
                ))
                destination.apply_snapshot(initial)
                before = destination.inspect()
                incomparable = normalize_record({
                    "key": {"id": 1},
                    "payload": {
                        "op": "r", "before": None, "after": {"id": 1, "name": "second"},
                        "source": {
                            "partition": {"topic": "changes", "partition": 0},
                            "offset": {"pos": "2"}, "table": "items",
                        },
                    },
                })
                with self.assertRaisesRegex(DestinationError, "cannot determine source offset order"):
                    destination.apply_snapshot(incomparable)
                self.assertEqual(destination.inspect(), before)

    def test_incomplete_transaction_survives_restart_and_replay_commits_atomically(self):
        records, ends, _ = generate_records(8, 3)
        target_txid = "tx-000001"
        target_records = []
        for record in records:
            if record.get("type") in ("begin", "end"):
                txid = record["transaction"]["id"]
            else:
                txid = record.get("payload", {}).get("transaction", {}).get("id")
            target_records.append(record)
            if txid == target_txid and record.get("type") == "begin":
                break

        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parents[1]) as temporary:
            path = Path(temporary) / "state.sqlite3"
            with SQLiteDestination(path) as destination:
                result = ingest_records(target_records, destination)
                self.assertEqual(result.incomplete_transaction, target_txid)
                before = destination.inspect()
                self.assertEqual(before["pending_transactions"][0]["row_count"], 0)
                self.assertEqual(before["checkpoints"][0]["offset"], {"pos": ends[0]})
            with SQLiteDestination(path) as destination:
                ingest_records(records, destination)
                recovered = destination.inspect()
            reference_path = Path(temporary) / "reference.sqlite3"
            with SQLiteDestination(reference_path) as destination:
                ingest_records(records, destination)
                reference = destination.inspect()
            self.assertEqual(recovered, reference)
            self.assertEqual(recovered["checkpoints"][0]["offset"], {"pos": ends[-1]})


if __name__ == "__main__":
    unittest.main()
