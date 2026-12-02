# Linux perf Sampling Trace Attribution Engine

A dependency-free offline Rust engine for bounded, versioned JSONL sampling events. Each record requires `version: 1`, a nondecreasing nanosecond `ts` except where a clock discontinuity is reported, and a `type` of `process`, `thread`, `sample`, or `lost`. Process and thread metadata are stateful; a sample is accepted only when its thread maps to the supplied process. Frames are listed leaf-first in input and emitted root-first as folded stacks. Exact `(module,address)` symbol mappings resolve frame names; absent symbols are retained as `module+offset` and counted as unmapped.

The reader limits each record to 1 MiB, total records to one million, frames per sample to 256, and JSON nesting depth to 32. In recovery mode (the default), malformed/unsupported records produce bounded diagnostics and processing resumes at the next line. `--strict` stops at the first invalid record. Backward timestamps and gaps greater than one second split confidence intervals. Lost event counts and unmapped frames remain explicit. `samples + lost` is the conservation total for observed sample records and reported lost counts; diagnostics also identify rejected records that cannot be attributed.

Symbol map lines use `MODULE ADDRESS NAME`, with decimal or `0x` hexadecimal addresses. Folded stacks go to stdout; a machine-readable diagnostics and interval JSON document goes to stderr.

```sh
cargo test --offline --manifest-path projects/perf-sample-attributor/Cargo.toml
cargo clippy --offline --manifest-path projects/perf-sample-attributor/Cargo.toml --all-targets -- -D warnings
cargo run --offline --quiet --manifest-path projects/perf-sample-attributor/Cargo.toml -- --symbols projects/perf-sample-attributor/symbols/demo.map projects/perf-sample-attributor/traces/committed.jsonl
```
