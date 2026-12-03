# Raft Snapshot Installer

This crate transfers a Raft state-machine snapshot as a versioned manifest and bounded,
zero-based chunks. SHA-256 hashes protect every chunk and the complete payload. The receiver
accepts reordered chunks, treats identical duplicates as idempotent, and rejects chunks that
do not match the staged manifest. A snapshot ID binds the last included index, term and full
snapshot digest.

Each transfer is stored below `staging/<snapshot-id>`. Chunk bytes are fsynced before their
sequence is checkpointed, and recovery rebuilds that checkpoint from verified files. Invalid
stages are moved to `quarantine/`. Installation assembles and verifies a private candidate under
`published/`, fsyncs it, then atomically replaces the `current` pointer. That pointer rename is
the publication commit point. A process restart can therefore either resume a stage or use the
old/new fully verified snapshot; it never observes a partially assembled payload.

The receiver serializes writers with an OS advisory lock, rejects lower terms and non-advancing
indices, removes staging data after commit, and retains the current plus one prior verified
snapshot. Quarantined data is kept for inspection.

Run the simulator with:

```sh
cargo run --manifest-path projects/raft-snapshot-installer/Cargo.toml -- \
  simulate projects/raft-snapshot-installer/fixtures/snapshot.json \
  --interrupt-after 3 --json
cargo run --manifest-path projects/raft-snapshot-installer/Cargo.toml -- \
  simulate projects/raft-snapshot-installer/fixtures/snapshot.json \
  --resume --json
```

The fixture contains `last_included_index`, `last_included_term`, optional `chunk_size`, and a
JSON `state` value. The first command leaves a durable partial transfer. The second resumes it
from `.snapshot-installer-state/` next to the fixture and publishes the completed snapshot.
