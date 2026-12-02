# async-stack-aggregator

A bounded Rust CLI for aggregating weighted timestamped stack samples. Input is UTF-8 JSON Lines, one object per nonblank line:

```json
{"timestamp":12,"weight":3,"frames":["server","handle_request","parse"]}
```

Frames are ordered root to leaf; weights are positive `u64` costs, timestamps are unsigned integer ticks in caller-selected units. A record is limited to 1 MiB, 512 frames and 4096 UTF-8 bytes per frame; at most one million valid records are accepted. Malformed records are reported to stderr with their line number and do not discard valid records.

`cargo run --release -- folded profile.jsonl` writes lexically sorted folded stacks (`frame;child weight`). The `json` and `report` commands produce JSON with inclusive prefix costs, leaf self costs, total accepted weight and diagnostics. `--start` and `--end` select an inclusive timestamp window, and `--top N` limits output paths by inclusive cost (ties are lexical). Costs use checked arithmetic; overflowing records are diagnosed.

Run `cargo test` and `cargo clippy -- -D warnings` from this directory.
