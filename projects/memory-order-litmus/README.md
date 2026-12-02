# Memory-order litmus executor

Run `cargo run --offline -- --model tso fixtures/store-buffering.litmus` or select `sc`. The bounded language uses `init`, `thread`, `load dst = address relaxed|sc`, `store address = integer relaxed|sc`, `fence relaxed|sc`, and `fetch_add dst = address + integer relaxed|sc`.

TSO buffers relaxed stores per thread and forwards a thread's newest buffered write to its loads. SC makes stores immediately visible. Fences and atomic read-modify-write operations drain the issuing thread's buffer. Exploration is breadth-first, outcomes are sorted, and each outcome retains its first deterministic witness. `--max-states` bounds exploration.
