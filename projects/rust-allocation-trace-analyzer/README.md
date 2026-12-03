# Rust Allocation Trace Analyzer

A bounded, streaming analyzer for JSON Lines allocation traces. It reports live-byte peaks, allocation lifetimes, per-tag and size-class attribution, churn, and allocations still live at the end of the input. End-of-input allocations are right-censored: they are reported as retained, with leak suspicion qualified by their age and trace uncertainty rather than treated as proven leaks.

## Event format

Each non-empty line is one JSON object. `seq` is the event sequence number, expected to start at zero and increase by one; `time_ns` is its monotonic timestamp in nanoseconds, and `op` is `alloc` or `free`.

```json
{"seq":0,"time_ns":1000,"op":"alloc","id":"a1","size":128,"tag":"request"}
{"seq":1,"time_ns":1800,"op":"free","id":"a1"}
```

An allocation requires a unique live `id`, a non-negative `size` in bytes, and a `tag` string. A free names the live allocation by `id`; its size and tag come from the matching allocation. Sequence and timestamp ordering are checked. Gaps, duplicate or out-of-order events, unmatched frees, input truncation, and bounded-state limits are surfaced as diagnostics and uncertainty markers. A trace may begin or end mid-lifetime; unmatched events are not silently discarded.

## CLI

Analyze a trace and print a deterministic JSON report:

```text
rust-allocation-trace-analyzer analyze INPUT|- [--max-events N] [--max-live N] [--max-groups N] [--max-line-bytes N] [--short-lifetime-ns N] [--leak-age-ns N]
```

`-` reads from standard input. Reports include fixed log2 lifetime buckets, separate global byte-accounting and timing confidence flags, capped representative allocations, and uncertainty markers when limits or malformed events affect reconstruction.

Generate a reproducible synthetic trace to standard output:

```text
rust-allocation-trace-analyzer generate --profile churn|retained|mixed|incomplete --seed N --allocations N
```

The `churn` profile emphasizes short-lived allocations, `retained` keeps allocations live longer, `mixed` combines both patterns, and `incomplete` leaves a live suffix to exercise right-censored lifetime reporting. Reusing a profile, seed, and allocation count yields the same trace.
The CLI accepts up to 1,000,000 allocations per generated trace and streams output to standard output.

## Development

Run the crate's checks from this directory:

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```
