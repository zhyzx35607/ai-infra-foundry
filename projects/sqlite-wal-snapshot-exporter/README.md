# SQLite WAL snapshot exporter

`wal_snapshot` reconstructs a standalone SQLite file from a quiescent main
database file and its matching write-ahead log. It validates the SQLite and
WAL headers, page size, WAL salts, and rolling checksums, then applies pages
only through the last valid WAL commit marker. A later uncommitted transaction
is ignored, and the final database is truncated to the page count recorded by
the last commit.

The exporter reads source files without asking SQLite to checkpoint or mutate
them. It rejects inconsistent captures and active SQLite shared-memory locks,
and writes output through a temporary file followed by an atomic replacement.
The output path must be distinct from both source paths.

From this directory, run:

```sh
python -m compileall -q wal_snapshot
python -m wal_snapshot.verify --seed 50 --page-sizes 512,4096,65536
python -m wal_snapshot.verify --truncate-matrix --checksum-corruption --json
```

The verifier creates actual SQLite databases in WAL mode, saves database/WAL
captures, exports them, and checks both `PRAGMA integrity_check` and query
results against committed reference states. It also exercises truncated WAL
tails and checksum damage. No third-party Python packages are required.

The command-line form is:

```sh
python -m wal_snapshot DB_PATH OUTPUT_PATH [--wal WAL_PATH]
```

When `--wal` is omitted, the exporter checks for the usual `DB_PATH-wal`
sidecar. An incomplete WAL tail is reported in the result and excluded;
invalid data within committed history is an error. This is an offline
snapshot tool, not a live backup API: capture the database and WAL together
after writers and readers have quiesced.
