# Rust Async Backpressure and Queue-Bound Analyzer

A lightweight syntactic analyzer for Rust async queue patterns. It reports unbounded channel construction, recognized sends inside repeated loops, and send results that do not appear to be handled. Findings include the source path, location, certainty, and supporting evidence. Unsupported syntax and flow produce diagnostics.

## Run

```sh
cargo run --manifest-path projects/rust-async-backpressure-analyzer/Cargo.toml -- path/to/source.rs
cargo run --manifest-path projects/rust-async-backpressure-analyzer/Cargo.toml -- --max-files 500 src/
cargo test --manifest-path projects/rust-async-backpressure-analyzer/Cargo.toml
```

The path can be a Rust source file or a directory. Directory traversal is sorted and skips `.git` and `target`. The default scan limit is 1,000 Rust files. The command writes a JSON report to standard output. `--help` prints usage. Invalid limits and command-line options exit with status 2.

## Report

The top-level report contains `files_scanned`, `findings`, and `diagnostics`. Findings include `path`, `rule`, `certainty`, `message`, `line`, `column`, and `evidence`. Diagnostics include `path`, `line`, and `message`. Results are sorted by path and source location for stable output.

The library exposes `analyze_path(&Path, max_files)`, `analyze(&Path)` with the default file limit, and serializable `Report`, `Finding`, and `Diagnostic` types.

## Analysis scope

The analyzer recognizes syntactic two-element tuple bindings from channel constructors whose paths mention `mpsc`, `broadcast`, `oneshot`, `flume`, or `async_channel`. It tracks simple `.clone()` bindings and send/receive calls on those names. Rules include `unbounded-channel`, `unbounded-producer-loop`, and `ignored-send-result`. Macro bodies, spawned task capture/completion, and `loop`-expression flow are marked with diagnostics where visible.

This analyzer does not perform Rust type checking, capacity propagation, dynamic dispatch analysis, complex destructuring, interprocedural handle tracking, or task join analysis. Send-result and repeated-flow findings are syntactic evidence that should be reviewed in context. A clean report does not prove that a program is bounded.
