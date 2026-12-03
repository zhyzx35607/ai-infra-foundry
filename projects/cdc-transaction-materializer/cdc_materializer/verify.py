"""Generated-stream subprocess verifier for crash-safe transaction boundaries."""

from __future__ import annotations

import json
import os
import random
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any, Iterable

from .destination import SQLiteDestination
from .engine import ingest_path


CRASH_STAGES = (
    "after_begin",
    "after_row",
    "before_commit",
    "during_commit",
    "after_commit",
)
PARTITION = {"connector": "inventory", "server": "warehouse-1"}


def _source(sequence: int, table: str | None = None) -> dict[str, Any]:
    source: dict[str, Any] = {
        "partition": PARTITION,
        "offset": {"pos": sequence},
    }
    if table is not None:
        source["table"] = table
    return source


def generate_records(seed: int, transactions: int) -> tuple[list[dict[str, Any]], list[int], int]:
    """Return a deterministic stream, each transaction END offset, and prefix offset."""
    rng = random.Random(seed)
    records: list[dict[str, Any]] = []
    end_offsets: list[int] = []
    sequence = 0

    snapshot_key = {"tenant_id": -1, "id": 0}
    records.append(
        {
            "key": snapshot_key,
            "payload": {
                "op": "r",
                "before": None,
                "after": {**snapshot_key, "value": "seeded-snapshot"},
                "source": _source(sequence, "inventory"),
            },
        }
    )
    sequence += 1
    # Kafka's null-value tombstone is tracked as an event but is not a row DELETE.
    records.append({"type": "tombstone", "key": snapshot_key, "source": _source(sequence)})
    prefix_offset = sequence
    sequence += 1

    for index in range(transactions):
        txid = f"tx-{index:06d}"
        table = "inventory" if index % 2 else "orders"
        key = {"tenant_id": index % 19, "id": index + 1}
        initial = {**key, "value": rng.randrange(1_000_000), "revision": 1}
        updated = {**initial, "value": rng.randrange(1_000_000), "revision": 2}
        records.append(
            {"type": "begin", "transaction": {"id": txid}, "source": _source(sequence)}
        )
        sequence += 1
        records.append(
            {
                "key": key,
                "payload": {
                    "op": "c",
                    "before": None,
                    "after": initial,
                    "source": _source(sequence, table),
                    "transaction": {"id": txid, "total_order": 0},
                },
            }
        )
        sequence += 1
        if index % 17 == 0:
            second_op, second_before, second_after = "d", initial, None
        else:
            second_op, second_before, second_after = "u", initial, updated
        records.append(
            {
                "key": key,
                "payload": {
                    "op": second_op,
                    "before": second_before,
                    "after": second_after,
                    "source": _source(sequence, table),
                    "transaction": {"id": txid, "total_order": 1},
                },
            }
        )
        sequence += 1
        records.append(
            {
                "type": "end",
                "transaction": {"id": txid, "event_count": 2},
                "source": _source(sequence),
            }
        )
        end_offsets.append(sequence)
        sequence += 1

    return records, end_offsets, prefix_offset


def _write_stream(path: Path, records: Iterable[dict[str, Any]]) -> None:
    with path.open("w", encoding="utf-8") as output:
        for record in records:
            output.write(json.dumps(record, sort_keys=True, separators=(",", ":")))
            output.write("\n")


def _checkpoint(state: dict[str, Any]) -> dict[str, Any]:
    matches = [entry for entry in state["checkpoints"] if entry["partition"] == PARTITION]
    if len(matches) != 1:
        raise AssertionError(f"expected exactly one checkpoint for {PARTITION!r}, got {matches!r}")
    return matches[0]["offset"]


def _crash_subprocess(database: Path, stream: Path, txid: str, stage: str) -> None:
    project_root = Path(__file__).resolve().parent.parent
    process = subprocess.run(
        [
            sys.executable,
            "-m",
            "cdc_materializer.verify",
            "--worker",
            str(database),
            str(stream),
            txid,
            stage,
        ],
        cwd=project_root,
        capture_output=True,
        text=True,
        check=False,
    )
    if process.returncode != 86:
        raise AssertionError(
            f"crash worker at {stage} exited {process.returncode}, expected 86; "
            f"stderr={process.stderr[-1000:]!r} stdout={process.stdout[-1000:]!r}"
        )


def _worker(database: str, stream: str, target_txid: str, target_stage: str) -> int:
    def transaction_commit_hook(txid: str) -> None:
        if txid == target_txid and target_stage == "during_commit":
            # At this point row writes, event IDs, checkpoint updates and
            # pending-log deletion have run, but SQLite has not committed.
            os._exit(86)

    row_number = 0

    def crash_hook(stage: str, event) -> None:
        nonlocal row_number
        if event.txid != target_txid:
            return
        if stage == "after_row":
            row_number += 1
        if stage == target_stage and (stage != "after_row" or row_number == 1):
            # This deliberately bypasses finally blocks and connection close,
            # as a process crash would. SQLite must recover from its WAL.
            os._exit(86)

    with SQLiteDestination(database, transaction_commit_hook=transaction_commit_hook) as destination:
        ingest_path(stream, destination, transition_hook=crash_hook)
    return 0


def run_verification(seed: int, transactions: int, crash_points: Iterable[str]) -> dict[str, Any]:
    if transactions < 1:
        raise ValueError("transactions must be at least one")
    stages = tuple(crash_points)
    unknown = sorted(set(stages) - set(CRASH_STAGES))
    if unknown:
        raise ValueError(f"unsupported crash points: {', '.join(unknown)}")
    if len(set(stages)) != len(stages):
        raise ValueError("crash points must not be repeated")

    project_root = Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix=".verify-", dir=project_root) as temp_dir:
        scratch = Path(temp_dir)
        stream = scratch / "generated.jsonl"
        records, end_offsets, prefix_offset = generate_records(seed, transactions)
        _write_stream(stream, records)

        reference_db = scratch / "reference.sqlite3"
        with SQLiteDestination(reference_db) as destination:
            reference_result = ingest_path(stream, destination)
            reference = destination.inspect()
        if reference_result.incomplete_transaction is not None:
            raise AssertionError("uninterrupted reference replay ended with an incomplete transaction")
        if reference["pending_transactions"]:
            raise AssertionError("uninterrupted reference replay retained pending transactions")

        target_index = transactions // 2
        target_txid = f"tx-{target_index:06d}"
        partial_count = {
            "after_begin": 0,
            "after_row": 1,
            "before_commit": 2,
            "during_commit": 2,
        }
        verified: list[dict[str, Any]] = []
        for stage in stages:
            crash_db = scratch / f"crash-{stage}.sqlite3"
            _crash_subprocess(crash_db, stream, target_txid, stage)
            with SQLiteDestination(crash_db) as destination:
                interrupted = destination.inspect()
                target_pending = [
                    item for item in interrupted["pending_transactions"] if item["txid"] == target_txid
                ]
                if stage == "after_commit":
                    if target_pending:
                        raise AssertionError("committed transaction remained in the pending log")
                    expected_offset = {"pos": end_offsets[target_index]}
                else:
                    if len(target_pending) != 1:
                        raise AssertionError(
                            f"{stage} crash did not preserve exactly one pending target transaction"
                        )
                    if target_pending[0]["row_count"] != partial_count[stage]:
                        raise AssertionError(
                            f"{stage} crash staged {target_pending[0]['row_count']} rows, "
                            f"expected {partial_count[stage]}"
                        )
                    expected_offset = (
                        {"pos": end_offsets[target_index - 1]}
                        if target_index > 0
                        else {"pos": prefix_offset}
                    )
                actual_offset = _checkpoint(interrupted)
                if actual_offset != expected_offset:
                    raise AssertionError(
                        f"{stage} crash checkpoint {actual_offset!r}; expected {expected_offset!r}"
                    )

                if stage != "after_commit":
                    target_key = {"tenant_id": target_index % 19, "id": target_index + 1}
                    visible = any(
                        row["key"] == target_key and row["table"] == ("inventory" if target_index % 2 else "orders")
                        for row in interrupted["rows"]
                    )
                    if visible:
                        raise AssertionError("partially committed transaction leaked a destination row")

                # A complete replay must recover pending records and deduplicate
                # all commits that happened before the injected process death.
                ingest_path(stream, destination)
                recovered = destination.inspect()
            if recovered != reference:
                raise AssertionError(f"replay after {stage} crash diverged from uninterrupted state")
            verified.append({"crash_point": stage, "checkpoint_atomic": True, "replay_equivalent": True})

        return {
            "seed": seed,
            "transactions": transactions,
            "generated_records": len(records),
            "reference_rows": len(reference["rows"]),
            "crash_points": verified,
            "final_state_equivalent": True,
        }


def _main_worker(argv: list[str]) -> int:
    if len(argv) != 5:
        raise SystemExit("worker usage: --worker DATABASE INPUT TXID CRASH_POINT")
    return _worker(argv[1], argv[2], argv[3], argv[4])


def main(argv: list[str] | None = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    if args and args[0] == "--worker":
        return _main_worker(args)

    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=48)
    parser.add_argument("--transactions", type=int, default=1_000)
    parser.add_argument(
        "--crash-points",
        default="all",
        help="all, none, or a comma-separated subset of: " + ", ".join(CRASH_STAGES),
    )
    options = parser.parse_args(args)
    if options.crash_points == "all":
        stages = CRASH_STAGES
    elif options.crash_points == "none":
        stages = ()
    else:
        stages = tuple(item.strip() for item in options.crash_points.split(",") if item.strip())
    try:
        result = run_verification(options.seed, options.transactions, stages)
    except (OSError, ValueError, RuntimeError, AssertionError) as exc:
        print(f"verification failed: {exc}", file=sys.stderr)
        return 1
    print(json.dumps(result, sort_keys=True, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
