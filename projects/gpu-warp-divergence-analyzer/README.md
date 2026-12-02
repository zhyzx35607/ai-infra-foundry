# GPU Warp Divergence Trace Cost Analyzer

An offline Rust CLI for comparing branch structures from compact per-warp traces. It models serialized path instruction work and active-lane instruction work without claiming device timing, compiler behavior, or scheduler accuracy.

## Trace format

Input is a JSON object with `warp_width` (1–64) and at most 4096 `branches`. Each branch has a `name` (up to 128 UTF-8 bytes), `then_lanes` (unsigned integer bit mask; bit *i* means lane *i* takes the then path), `then_steps`, and `else_steps` (each at most 1,000,000).

For each nonempty path, the model adds its path length once to serialized work. Active-lane work is `then_lane_count × then_steps + else_lane_count × else_steps`. Efficiency is active-lane work divided by `warp_width × serialized_work`. The model assumes immediate reconvergence at the branch join and independent trace entries; it omits nested control flow, predicated instructions, issue width, memory stalls, compiler transformations, and hardware timing. Empty paths contribute no serialized work. An all-empty trace reports efficiency 1 by convention.

## Usage

```sh
cargo run --offline --manifest-path Cargo.toml -- generate 32 42 alternating > trace.json
cargo run --offline --manifest-path Cargo.toml -- analyze trace.json
```

Patterns are `uniform-then`, `uniform-else`, `alternating`, `split`, and `random`. Generation emits eight branches and uses a fixed SplitMix64 sequence, so identical arguments produce identical JSON.

```sh
cargo test --offline --manifest-path Cargo.toml
cargo fmt --manifest-path Cargo.toml -- --check
cargo clippy --offline --manifest-path Cargo.toml --all-targets -- -D warnings
```
