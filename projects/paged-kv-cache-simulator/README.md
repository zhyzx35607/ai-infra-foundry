# Paged KV-cache allocation simulator

This crate replays bounded inference sequences against a fixed pool of equal-sized KV blocks. It reports admission, peak physical blocks, reserved and resident token slots, internal block waste, allocation failures, and a stable event trace. The model estimates token slots; it does not estimate bytes or serving-stack overhead.

Each sequence has an arrival tick, prompt length, total decode growth, tokens generated per tick, and a lifetime. Prompt blocks are allocated at admission. On later ticks, each active sequence grows by up to `tokens_per_tick`, bounded by its requested decode length. At one tick, completions happen first, followed by growth in sequence-ID order, then arrivals in sequence-ID order. A sequence remains active for at least one tick and until decode completes. A failed growth is retried on each following tick until completion; rejected admissions are not retried.

Block capacity is `capacity_blocks * block_tokens`. Prompt and growth allocations reserve whole blocks. `peak_occupied_tokens` is the reserved block capacity at the peak, `peak_live_tokens` counts each sequence's logical tokens, and `peak_resident_tokens` counts shared prefix data once. `peak_internal_waste_tokens` is reserved capacity minus distinct resident tokens, so both unused space in the last block and fragmentation from sharing are visible.

`allocation_failures` counts rejected admissions and individual growth attempts that could not reserve their next block. A blocked sequence retries at the next tick, so one sequence may contribute several failures before it completes.

With `exact_prefix` sharing, `shared_prefix` is a workload-provided identity key and `shared_prefix_tokens` is its length. The simulator trusts the key to identify identical content, requires the same length for every use of a key, and shares only complete blocks of that prefix. A partial prefix block remains private. Disabled sharing allocates each prefix privately, allowing the same workload to be compared under both policies.

Run a seeded comparison:

```sh
cargo run --manifest-path projects/paged-kv-cache-simulator/Cargo.toml -- \
  --seed 42 --sequences 40 --capacity-blocks 256 \
  --block-sizes 4,8,16,32 --sharing compare
```

The CLI prints one JSON object per block-size and sharing-policy pair. Generated-workload reports include the seed and sequence count; all reports include capacity, block size, policy, metrics, outcomes, and trace. Repeating a run with the same arguments produces byte-identical JSONL output.

For a supplied workload, the first nonblank JSONL record must configure version and capacity. Later records contain a sequence object. `arrival`, `prompt_tokens`, `decode_tokens`, `tokens_per_tick`, and `lifetime` are required; `shared_prefix` and `shared_prefix_tokens` are optional.

```jsonl
{"type":"config","version":1,"capacity_blocks":256}
{"type":"sequence","sequence":{"id":"a","arrival":0,"prompt_tokens":32,"decode_tokens":16,"tokens_per_tick":2,"lifetime":20,"shared_prefix":"system","shared_prefix_tokens":8}}
```

Compare that input using `--input workload.jsonl --block-sizes 4,8,16 --sharing compare`. Capacity comes from the config record. Blank lines are ignored, and JSONL syntax and record-order errors include their line number.

Run the focused checks:

```sh
cargo test --manifest-path projects/paged-kv-cache-simulator/Cargo.toml
cargo clippy --manifest-path projects/paged-kv-cache-simulator/Cargo.toml --all-targets -- -D warnings
```
