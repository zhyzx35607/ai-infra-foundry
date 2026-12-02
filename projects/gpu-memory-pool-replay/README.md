# GPU Memory Pool Replay

Deterministically replays bounded GPU allocation traces against first-fit, best-fit, and size-class placement. Free blocks may be coalesced; allocated blocks preserve requested alignment. Capacity failures are counted and replay continues. Reports include peak reserved/live bytes, maximum external fragmentation, reuse events, failures, and final reservation.

Trace JSON has a positive `capacity` and events such as `{"op":"alloc","id":1,"size":128,"alignment":64,"lifetime":5}` and `{"op":"free","id":1}`. Alignment must be a positive power of two, sizes/lifetimes positive, IDs unique while live, and frees must refer to live IDs. Input is limited to 64 MiB and one million events.

`cargo run --offline -- trace.json` prints the three policy reports. `cargo run --offline -- --generate 42 1000 4096 32 16777216` emits a seeded deterministic trace. Run `cargo fmt --check`, `cargo test --offline`, and `cargo clippy --offline --all-targets -- -D warnings`.
