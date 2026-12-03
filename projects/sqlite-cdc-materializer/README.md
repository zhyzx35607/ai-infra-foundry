# SQLite CDC Materializer

A standard-library JSONL consumer that applies complete source transactions to
SQLite and advances each source partition offset in the same database commit.
It stores incomplete transactions durably and makes no row changes until their
commit record arrives.

## Record format

Every record has `"version": 1`, a `type`, and a `partition`. A source offset is
a per-partition transaction sequence beginning at 1. `txid` identifies one
source transaction and appears on its begin, operations, and commit records.

```jsonl
{"version":1,"type":"begin","partition":"orders","offset":1,"txid":"o-1"}
{"version":1,"type":"insert","partition":"orders","txid":"o-1","table":"orders","values":{"id":7,"status":"new"}}
{"version":1,"type":"update","partition":"orders","txid":"o-1","table":"orders","set":{"status":"paid"},"where":{"id":7}}
{"version":1,"type":"delete","partition":"orders","txid":"o-1","table":"orders","where":{"id":99}}
{"version":1,"type":"commit","partition":"orders","txid":"o-1"}
```

`insert.values`, `update.set`, and each non-empty `where` object map validated
SQL identifiers to JSON scalar values. SQL values are bound parameters. This
small protocol intentionally has no expression syntax, joins, or DDL. A table
must already exist in the destination database.

The next new transaction for a partition must have offset `last_offset + 1`.
An exact replay of a committed transaction is suppressed; reusing an old offset
with different transaction content is a replay conflict. A gap is rejected.
The data operations, replay ledger, and new offset commit atomically.

Each received record is staged in SQLite. Reopening the database retains
incomplete transactions; `resume` reports them and later JSONL records continue
the staged transaction. `--max-staged-bytes` bounds the encoded staged input.

## Commands

Run from this directory:

```sh
python -m cdc_materializer apply --db materialized.sqlite changes.jsonl
python -m cdc_materializer inspect --db materialized.sqlite
python -m cdc_materializer resume --db materialized.sqlite [more-changes.jsonl]
```

Pass `-` or omit the input path to read JSONL from standard input. `inspect`
and `resume` print offsets and staged transaction summaries as JSON.

## Verification

```sh
python -m compileall -q cdc_materializer
python -m unittest discover -s tests
python -m cdc_materializer.crashcheck --seed 731 --transactions 500 --crashes 20
```
