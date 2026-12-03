# Transactional CDC Materializer

This project materializes a strict JSON representation of Debezium change events into SQLite. Source transaction rows are staged durably, but they do not become visible and do not advance a checkpoint until the matching transaction END is committed. Destination row changes, event deduplication, checkpoint advancement, and removal of the pending transaction log share one SQLite transaction.

The implementation uses only the Python standard library and supports Python 3.10+. Install it with `python3 -m pip install .` to get the `cdc-materializer` command, or invoke it in place with `PYTHONPATH=.` and `python3 -m cdc_materializer`.

## Supported input

Inputs are UTF-8 JSON Lines. Every record must provide non-empty `partition` and `offset` maps, either at the record's top level or in the source envelope. These maps identify a record for deduplication and checkpointing. Offsets within a partition must remain comparable and monotonically increasing; a shape/type change or mixed-direction compound offset is rejected rather than silently replacing a checkpoint.

Transaction controls use an explicit form:

```json
{"type":"begin","transaction":{"id":"tx-42"},"source":{"partition":{"topic":"db.changes","partition":0},"offset":{"pos":100}}}
{"type":"end","transaction":{"id":"tx-42","event_count":2},"source":{"partition":{"topic":"db.changes","partition":0},"offset":{"pos":103}}}
```

Rows use the Debezium payload shape, with a transport key required unless the record declares `primary_key` columns. The key is an object, so composite keys are represented directly. Data-changing operations require a transaction id and an integer `total_order`; ties, missing order values, or order regressions are rejected.

```json
{"key":{"tenant_id":3,"id":9},"payload":{"op":"u","before":{"tenant_id":3,"id":9,"name":"old"},"after":{"tenant_id":3,"id":9,"name":"new"},"source":{"partition":{"topic":"db.changes","partition":0},"offset":{"pos":101},"table":"customers"},"transaction":{"id":"tx-42","total_order":0}}}
```

The accepted operations are `c` (create/upsert), `u` (update/upsert), and `d` (delete). Snapshot `r` records are standalone and are applied atomically with their own checkpoint. A null transport value is represented as a tombstone and advances deduplication/checkpoint state without deleting the materialized row. Unsupported Debezium operations, malformed key fields, and snapshots inside source transactions are rejected.

## Commands

```text
cdc-materializer ingest --database state.sqlite3 --input changes.jsonl
cdc-materializer inspect --database state.sqlite3
cdc-materializer replay --database state.sqlite3 --input changes.jsonl
python3 -m cdc_materializer.verify --seed 48 --transactions 1000 --crash-points all
```

`ingest` and `replay` both accept `--max-transaction-events`, `--max-transaction-bytes`, and `--max-transaction-disk-bytes`. Their per-transaction buffer stays in memory up to a small threshold and spills to an ordered SQLite spool after that point. The disk budget counts serialized event payload bytes persisted to the spool (SQLite page/WAL metadata is implementation overhead); limits are checked before accepting each event. A failed or interrupted transaction remains in the destination's pending log with its last committed checkpoint unchanged. Replaying the source stream completes it idempotently.

The verifier creates a seeded stream, captures an uninterrupted reference state, then uses subprocesses that terminate without cleanup after BEGIN, a row, immediately before COMMIT, after all destination SQL writes but before COMMIT, and immediately after COMMIT. It checks that pre-commit crashes leave the checkpoint at the prior transaction, preserve pending recovery data, expose none of the partial transaction's row mutations, and converge to the uninterrupted state after replay.

## Development checks

```sh
python3 -m compileall -q cdc_materializer
python3 -m unittest discover -s tests -p 'test_*.py'
python3 -m cdc_materializer.verify --seed 48 --transactions 1000 --crash-points all
```
