"""Deterministic subprocess crash/replay verification for the CDC materializer.

The driver keeps an independent Python model of the source state.  Worker
processes apply complete batches or terminate abruptly after a chosen record,
leaving the parent to inspect what survived and replay the source transaction.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import random
import sqlite3
import subprocess
import sys
import tempfile
from typing import Any, Iterable

from .engine import Engine, GapError


PARTITION = "partition-0"
TABLE = "items"
CRASH_EXIT = 86


def _transaction(offset: int, kind: str, values: dict[str, Any]) -> list[dict[str, Any]]:
    txid = f"tx-{offset}"
    records: list[dict[str, Any]] = [
        {
            "version": 1,
            "type": "begin",
            "partition": PARTITION,
            "offset": offset,
            "txid": txid,
        }
    ]
    if kind == "insert":
        records.append(
            {
                "version": 1,
                "type": "insert",
                "partition": PARTITION,
                "txid": txid,
                "table": TABLE,
                "values": values,
            }
        )
    elif kind == "update":
        records.append(
            {
                "version": 1,
                "type": "update",
                "partition": PARTITION,
                "txid": txid,
                "table": TABLE,
                "set": {"value": values["value"], "revision": values["revision"]},
                "where": {"id": values["id"]},
            }
        )
    elif kind == "delete":
        records.append(
            {
                "version": 1,
                "type": "delete",
                "partition": PARTITION,
                "txid": txid,
                "table": TABLE,
                "where": {"id": values["id"]},
            }
        )
    else:  # pragma: no cover - transaction generation is the only caller
        raise ValueError(f"unknown operation {kind!r}")
    records.append(
        {
            "version": 1,
            "type": "commit",
            "partition": PARTITION,
            "txid": txid,
        }
    )
    return records


def _build_source(
    seed: int, count: int
) -> tuple[list[list[dict[str, Any]]], list[dict[int, tuple[str, int]]]]:
    """Return source transactions and an independent state snapshot per offset."""
    rng = random.Random(seed)
    state: dict[int, tuple[str, int]] = {}
    snapshots: list[dict[int, tuple[str, int]]] = [{}]
    transactions: list[list[dict[str, Any]]] = []
    key_count = max(4, min(48, count // 5 + 1))

    for offset in range(1, count + 1):
        key = rng.randrange(key_count)
        choice = rng.random()
        current = state.get(key)
        if current is None:
            kind = "insert"
            value = (f"value-{seed}-{offset}", 0)
            state[key] = value
            payload = {"id": key, "value": value[0], "revision": value[1]}
        elif choice < 0.30:
            kind = "delete"
            del state[key]
            payload = {"id": key}
        else:
            kind = "update"
            value = (f"value-{seed}-{offset}", current[1] + 1)
            state[key] = value
            payload = {"id": key, "value": value[0], "revision": value[1]}

        transactions.append(_transaction(offset, kind, payload))
        snapshots.append(dict(state))
    return transactions, snapshots


def _write_records(path: Path, transactions: Iterable[list[dict[str, Any]]]) -> None:
    with path.open("w", encoding="utf-8", newline="\n") as stream:
        for transaction in transactions:
            for record in transaction:
                stream.write(json.dumps(record, sort_keys=True, separators=(",", ":")))
                stream.write("\n")


def _worker(db_path: Path, records_path: Path, cut_after: int | None) -> int:
    engine = Engine(str(db_path))
    applied = 0
    with records_path.open("r", encoding="utf-8") as stream:
        for line in stream:
            if not line.strip():
                continue
            engine.apply_jsonl_line(line)
            applied += 1
            if cut_after is not None and applied == cut_after:
                # Deliberately skip Python cleanup so this is a real process exit.
                os._exit(CRASH_EXIT)
    return 0


def _run_worker(
    project_root: Path,
    db_path: Path,
    records: Iterable[list[dict[str, Any]]],
    records_path: Path,
    *,
    cut_after: int | None = None,
) -> subprocess.CompletedProcess[str]:
    _write_records(records_path, records)
    command = [
        sys.executable,
        "-m",
        "cdc_materializer.crashcheck",
        "--worker",
        "--db",
        str(db_path),
        "--records",
        str(records_path),
    ]
    if cut_after is not None:
        command.extend(("--cut-after", str(cut_after)))
    return subprocess.run(
        command,
        cwd=project_root,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def _state_from_db(db_path: Path) -> dict[int, tuple[str, int]]:
    with sqlite3.connect(str(db_path)) as connection:
        rows = connection.execute(
            f"SELECT id, value, revision FROM {TABLE} ORDER BY id"
        ).fetchall()
    return {int(row[0]): (str(row[1]), int(row[2])) for row in rows}


def _assert_state(engine: Engine, db_path: Path, expected: dict[int, tuple[str, int]], offset: int) -> None:
    actual = _state_from_db(db_path)
    if actual != expected:
        raise AssertionError(
            f"materialized rows differ at offset {offset}: expected {expected!r}, got {actual!r}"
        )
    observed_offset = engine.inspect().get("offsets", {}).get(PARTITION, 0)
    if observed_offset != offset:
        raise AssertionError(
            f"partition offset differs: expected {offset}, got {observed_offset}"
        )


def run(seed: int, transactions_count: int, crashes: int) -> None:
    if transactions_count < 1:
        raise ValueError("transactions must be positive")
    if crashes < 0 or crashes > transactions_count:
        raise ValueError("crashes must be between zero and transactions")

    project_root = Path(__file__).resolve().parents[1]
    transactions, snapshots = _build_source(seed, transactions_count)

    # A crash is selected at a distinct transaction.  Rotating the cutoff covers
    # a durable begin, a staged data operation, and a process exit just after
    # commit (the source may replay that commit because it saw no acknowledgement).
    selector = random.Random(seed ^ 0xCDC5)
    positions = sorted(selector.sample(range(1, transactions_count + 1), crashes))
    crash_cuts = {offset: 1 + (index % 3) for index, offset in enumerate(positions)}

    with tempfile.TemporaryDirectory(
        prefix=".crashcheck-", dir=str(project_root)
    ) as temp_name:
        temp_dir = Path(temp_name)
        db_path = temp_dir / "materialized.sqlite3"
        records_path = temp_dir / "delivery.jsonl"
        with sqlite3.connect(str(db_path)) as connection:
            connection.execute(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, value TEXT NOT NULL, revision INTEGER NOT NULL)"
            )

        cursor = 1
        for offset in positions:
            if cursor < offset:
                result = _run_worker(
                    project_root,
                    db_path,
                    transactions[cursor - 1 : offset - 1],
                    records_path,
                )
                if result.returncode != 0:
                    raise RuntimeError(
                        f"worker failed before crash at source offset {offset}: "
                        f"exit={result.returncode}\n{result.stderr}"
                    )
                _assert_state(Engine(str(db_path)), db_path, snapshots[offset - 1], offset - 1)

            cut = crash_cuts[offset]
            result = _run_worker(
                project_root,
                db_path,
                [transactions[offset - 1]],
                records_path,
                cut_after=cut,
            )
            if result.returncode != CRASH_EXIT:
                raise RuntimeError(
                    f"expected injected crash at offset {offset}, got exit={result.returncode}\n"
                    f"stdout={result.stdout}\nstderr={result.stderr}"
                )

            engine = Engine(str(db_path))
            if cut < 3:
                _assert_state(engine, db_path, snapshots[offset - 1], offset - 1)
                staged = engine.inspect().get("staged", [])
                if not any(
                    item.get("partition") == PARTITION
                    and item.get("offset") == offset
                    and item.get("txid") == f"tx-{offset}"
                    and item.get("record_count") == cut
                    for item in staged
                ):
                    raise AssertionError(
                        f"incomplete source transaction {offset} was not durably staged"
                    )
            else:
                _assert_state(engine, db_path, snapshots[offset], offset)
                if engine.inspect().get("staged"):
                    raise AssertionError("committed transaction remained staged after process exit")

            # Restart from the source transaction boundary.  For cut 1 or 2 this
            # resumes durable staging; for cut 3 this is the at-least-once replay.
            result = _run_worker(
                project_root,
                db_path,
                [transactions[offset - 1]],
                records_path,
            )
            if result.returncode != 0:
                raise RuntimeError(
                    f"replay/resume failed at source offset {offset}: "
                    f"exit={result.returncode}\n{result.stderr}"
                )
            engine = Engine(str(db_path))
            _assert_state(engine, db_path, snapshots[offset], offset)

            # Replaying an already committed transaction must be stable even
            # when no process boundary falls inside it.
            before = (dict(engine.inspect().get("offsets", {})), _state_from_db(db_path))
            statuses = [
                engine.apply_jsonl_line(
                    json.dumps(record, sort_keys=True, separators=(",", ":"))
                )
                for record in transactions[offset - 1]
            ]
            after = (dict(engine.inspect().get("offsets", {})), _state_from_db(db_path))
            if before != after:
                raise AssertionError(f"duplicate replay changed state at offset {offset}")
            if not statuses or statuses[-1].get("status") != "duplicate":
                raise AssertionError(
                    f"exact replay at offset {offset} was not reported as duplicate: {statuses!r}"
                )
            cursor = offset + 1

        if cursor <= transactions_count:
            result = _run_worker(
                project_root,
                db_path,
                transactions[cursor - 1 :],
                records_path,
            )
            if result.returncode != 0:
                raise RuntimeError(
                    f"worker failed in final source range: exit={result.returncode}\n{result.stderr}"
                )

        engine = Engine(str(db_path))
        _assert_state(engine, db_path, snapshots[transactions_count], transactions_count)
        if engine.inspect().get("staged"):
            raise AssertionError("all source transactions committed but staging is not empty")

        # Verify a forward gap fails before any row or offset changes.
        before_gap = (dict(engine.inspect().get("offsets", {})), _state_from_db(db_path))
        gap = {
            "version": 1,
            "type": "begin",
            "partition": PARTITION,
            "offset": transactions_count + 2,
            "txid": "intentional-gap",
        }
        try:
            engine.apply_jsonl_line(json.dumps(gap, sort_keys=True, separators=(",", ":")))
        except GapError:
            pass
        else:
            raise AssertionError("source-order gap was accepted")
        after_gap = (dict(engine.inspect().get("offsets", {})), _state_from_db(db_path))
        if after_gap != before_gap:
            raise AssertionError("rejected source-order gap changed rows or offsets")


def _parse_args(argv: list[str] | None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=731)
    parser.add_argument("--transactions", type=int, default=500)
    parser.add_argument("--crashes", type=int, default=20)
    parser.add_argument("--worker", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--db", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--records", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--cut-after", type=int, help=argparse.SUPPRESS)
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = _parse_args(argv)
    if args.worker:
        if args.db is None or args.records is None:
            raise SystemExit("worker requires --db and --records")
        if args.cut_after is not None and args.cut_after < 1:
            raise SystemExit("--cut-after must be positive")
        return _worker(args.db, args.records, args.cut_after)
    run(args.seed, args.transactions, args.crashes)
    print(
        f"crashcheck passed: transactions={args.transactions} crashes={args.crashes} seed={args.seed}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
