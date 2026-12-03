# SQL Transaction Lock-Conflict Analyzer

This offline analyzer turns bounded JSONL lock traces into wait-for and deadlock graphs, and reports opposite lock acquisition orders with transaction provenance. It analyzes declared events only; it does not parse SQL or claim complete database semantics.

```sh
cargo run --manifest-path projects/sql-lock-conflict-analyzer/Cargo.toml -- projects/sql-lock-conflict-analyzer/fixtures/deadlock.jsonl
cargo run --manifest-path projects/sql-lock-conflict-analyzer/Cargo.toml -- --max-bytes 200000 --max-events 5000 - < trace.jsonl
```

Each non-empty line is one JSON object. The schema is:

```json
{"type":"acquire","transaction":"tx-1","resource":"accounts:1","mode":"exclusive"}
{"type":"release","transaction":"tx-1","resource":"accounts:1"}
{"type":"wait","transaction":"tx-2","resource":"accounts:1","mode":"exclusive"}
{"type":"unsupported","construct":"select_for_update","detail":"statement intent is not modeled"}
```

`mode` is `shared`, `exclusive`, or `update`. Transaction and resource identifiers are opaque, case-sensitive strings. They must be non-empty, at most 256 UTF-8 bytes, and contain no control characters. Unsupported `construct` identifiers follow the same rules; optional `detail` is limited to 256 bytes. Blank lines are ignored. Invalid JSON and malformed supported events fail with a line-numbered error. An `unsupported` event produces an explicit coverage diagnostic. An unrecognized string `type` is retained as an `unsupported_event_type` diagnostic instead of being silently ignored.

An acquisition holds one lock until its matching release. Shared locks are compatible with shared locks; all other mode pairs conflict. A wait event records an outstanding request when it has an earlier conflicting holder; the request ends when that transaction acquires the resource. The reported `wait_for` graph uses requests still outstanding and conflicting holders still held at the end of the trace. A wait without an earlier conflicting holder produces an `unblocked_wait` diagnostic. Reentrant acquisition is not modeled and produces `duplicate_acquisition`; releasing an unheld lock produces `unmatched_release`.

The output is one JSON object on stdout, with `wait_for` edges (`waiter`, `blocker`, and `resource`), `deadlocks`, `lock_order_inversions`, `diagnostics`, and a `coverage` statement. Each diagnostic has a `kind`, zero-based `event_index`, and human-readable `message`; kinds include `unsupported_construct`, `unsupported_event_type`, `unblocked_wait`, `duplicate_acquisition`, and `unmatched_release`. Each deadlock witness lists a simple cycle of transactions; `resources[i]` is the resource on the edge from `transactions[i]` to the next transaction, wrapping at the end. The analyzer reports one deterministic witness per cyclic strongly connected component, rotated to start at its lexicographically smallest transaction. Components and witnesses are sorted deterministically. If multiple resources connect the same pair in the wait-for graph, the witness uses the lexicographically smallest one.

An inversion is reported when one transaction acquires resource A while holding B and another acquires B while holding A. Each result identifies both transactions and the resource pair. The order is inferred only from locks simultaneously held at acquisition time; it is not inferred from SQL text.

The analyzer does not infer implicit locks, lock escalation, predicate or range locks, isolation-level behavior, or engine-specific rules. Callers must include those effects in the trace or represent unmodeled SQL constructs with `unsupported`; the `coverage` field states this limit. The default input cap is 1 MiB and 20,000 events. `--max-bytes` and `--max-events` configure these caps; exceeding either rejects the whole input rather than truncating it. Limits count UTF-8 input bytes and non-empty events.
