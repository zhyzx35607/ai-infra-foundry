# Paged KV-cache allocation simulator

This crate replays bounded inference sequences against a fixed pool of equal-sized KV blocks. It reports admission, peak physical blocks, occupied tokens, internal block waste, failures, and a stable event trace. Exact-prefix mode shares one physical prefix allocation among sequences with the same `shared_prefix` key.

Run a deterministic comparison with `cargo run --manifest-path projects/paged-kv-cache-simulator/Cargo.toml -- --seed 42 --sequences 40 --capacity-blocks 256 --block-sizes 4,8,16,32`. Output is one JSON object per block-size and sharing-policy pair.

JSONL input begins with `{"type":"config","version":1,"capacity_blocks":256}` followed by records shaped as `{"type":"sequence","sequence":{"id":"a","arrival":0,"prompt_tokens":32,"decode_tokens":16,"tokens_per_tick":2,"lifetime":20,"shared_prefix":"system","shared_prefix_tokens":8}}`. The CLI capacity is taken from the config record while block sizes and sharing modes remain command-line comparison parameters.

Run `cargo test --manifest-path projects/paged-kv-cache-simulator/Cargo.toml` and `cargo clippy --manifest-path projects/paged-kv-cache-simulator/Cargo.toml --all-targets -- -D warnings` to validate.
