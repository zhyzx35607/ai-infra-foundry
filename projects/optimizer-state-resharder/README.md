# Streaming Distributed Optimizer-State Resharder

This project is a local, offline engine for moving flattened Adam first- and
second-moment state between training world sizes. It operates on the format
defined here; it does not inspect safetensors files or plan tensor subsets.

## Local checkpoint format

A checkpoint is a directory containing `manifest.json` and binary rank files.
The version 1 JSON manifest records the world size, stable parameter IDs,
shapes, dtype, optimizer step, per-rank file names, and intervals. Each
interval maps a half-open flattened parameter range `[start, end)` to byte
offsets in the rank's first- and second-moment files. The two offsets cover the
same element range, so moments remain aligned. Files contain raw little-endian
float16, bfloat16, float32, or float64 values without headers; the manifest
records SHA-256 checksums for source files. Paths are relative to the
checkpoint directory. The fixture CLI currently generates float32 or float64
payloads.

Coverage is checked per parameter: every element must appear exactly once,
with no overlap or gap, and every interval must agree with its parameter's
shape and dtype. Parameter IDs and step metadata survive resharding. Rank
partitions may have uneven element counts or be empty.

## Commands

Run commands from this directory. Generate a small fixture, inspect the plan,
execute it, then compare the logical states:

```sh
python -m optimizer_state_resharder fixture --output ./adam-source --world-size 7 --parameters 5 --elements 10003 --seed 1812
python -m optimizer_state_resharder plan --manifest ./adam-source/manifest.json --target-world 3
python -m optimizer_state_resharder execute --manifest ./adam-source/manifest.json --target-world 3 --output ./adam-target --buffer-mib 4
python -m optimizer_state_resharder compare --left-manifest ./adam-source/manifest.json --right-manifest ./adam-target/manifest.json
```

Execution writes into a private staging directory and publishes the complete
checkpoint directory with one atomic rename. An interruption leaves no
published destination manifest; retrying removes stale staging data and
rebuilds the destination. The executor copies bounded chunks and verifies
source and destination checksums.

## Verification and benchmark

```sh
python -m compileall -q optimizer_state_resharder
python -m optimizer_state_resharder.verify --seed 1812 --cases 200
python -m optimizer_state_resharder.benchmark --source-world 7 --target-world 3 --state-mib 256 --buffer-mib 4 --interrupt-and-resume
```

The verifier checks exact reconstruction of both moment streams, parameter
identity and step metadata, uneven splits, and zero-length ranks. The benchmark
measures peak resident memory in fresh processes at two checkpoint sizes and
checks that memory stays bounded by the configured streaming buffer. Its
`state-mib` value counts both moment payloads together.
