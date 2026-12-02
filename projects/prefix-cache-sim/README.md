# Prefix Cache Simulator

Replay prompt requests against a bounded cache of content-addressed, token-aligned blocks. The simulator is deterministic: JSONL lines are processed in file order, and request timestamps must be nondecreasing.

## Trace schema (version 1)

Each nonempty JSONL line is one request with exactly these fields:

```json
{"version":1,"session_id":"s1","tenant_id":"team-a","timestamp_ms":10,"tokens":[11,12,13,14,15]}
```

`version` must be `1`; IDs must be nonempty strings; `timestamp_ms` is an unsigned millisecond timestamp; `tokens` is an array of unsigned 32-bit token IDs. Unknown fields are rejected. Requests with equal timestamps retain file order. Session IDs are trace metadata; blocks can be reused across sessions. Only complete blocks from token position zero are cached; a trailing partial block is counted in input tokens but not as aligned or recomputed tokens.

## Cache behavior

The SHA-256 index uses a versioned domain separator, tenant scope, and the complete token sequence. A digest match is followed by tenant and token equality checks, so a hash collision cannot create a false hit. `isolated` mode includes tenant identity in the key and prevents cross-tenant reuse; `shared` mode uses a common scope and permits it.

`lru` evicts the least recently used resident block. `segmented-lru` admits blocks to a probationary segment, promotes a block on its first hit, and evicts probationary blocks before protected blocks; the protected segment is bounded to half of capacity (rounded up). Both policies account capacity in blocks. Capacity zero disables storage.

## CLI

```text
cargo run --manifest-path projects/prefix-cache-sim/Cargo.toml -- TRACE.jsonl \
  --block-size 16 --capacity-blocks 1024 --policy segmented-lru --tenant-mode isolated
```

Use `-` as the trace path to read stdin. The command writes one deterministic JSON report to stdout. `cache_hits` and `reused_tokens` count reusable complete blocks and their tokens. `recomputed_tokens` counts aligned tokens that missed. `aligned_tokens` excludes trailing partial blocks; `input_tokens` includes them. `evictions`, `resident_blocks`, and `peak_blocks` report capacity behavior.

## Verification

```sh
cargo test --manifest-path projects/prefix-cache-sim/Cargo.toml
cargo clippy --manifest-path projects/prefix-cache-sim/Cargo.toml --all-targets -- -D warnings
```
