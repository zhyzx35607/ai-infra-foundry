# Sampling Profiler Core

`sampling-profiler-core` ingests folded stacks, aggregates inclusive and
exclusive weights into deterministic call trees, and compares stack weights
across profiles. Trees and differential keys preserve optional time and thread
dimensions. Frame normalization supports exact names, lowercase names, and
replacement of hexadecimal addresses.

Each non-empty input line uses `frame;frame weight`. A backslash escapes the
next character, including a semicolon or backslash. Leading `time=<number>`
and `thread=<name>` frames are dimensions and are omitted from the call stack.
Weights must be finite and greater than zero. The parser bounds total input,
line length, sample count, frame count, and retained diagnostics.

```sh
cargo test --manifest-path projects/sampling-profiler-core/Cargo.toml --offline
cargo fmt --manifest-path projects/sampling-profiler-core/Cargo.toml -- --check
cargo clippy --manifest-path projects/sampling-profiler-core/Cargo.toml --offline -- -D warnings
cargo run --manifest-path projects/sampling-profiler-core/Cargo.toml -- aggregate profile.folded
cargo run --manifest-path projects/sampling-profiler-core/Cargo.toml -- aggregate profile.folded --format folded --normalize strip-addresses
cargo run --manifest-path projects/sampling-profiler-core/Cargo.toml -- compare before.folded after.folded --top 20
```

The aggregate command emits deterministic JSON by default. Folded output
merges identical normalized stacks and dimensions. Comparison ranks increases
in stack weight first and uses the fully normalized stack key as a stable tie
breaker. A profile with a zero baseline reports no percentage change for an
added stack.
