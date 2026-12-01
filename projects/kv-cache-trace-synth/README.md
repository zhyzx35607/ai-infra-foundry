# KV Cache Trace Synth

A deterministic, seeded workload generator and event-driven KV-cache simulator. It creates request arrivals and prompt/generation lengths from configurable distributions, then emits allocation traces that can be used to exercise capacity planners without production traces.

The model schema describes decoder geometry and KV element size. KV bytes per token are computed as:

```text
layers * kv_heads * head_dim * dtype_bytes * 2
```

The factor of two accounts for keys and values. Arrival times use milliseconds; prompt and generation lengths use tokens. The generator assigns request identities in arrival order from the seed, so the same validated parameters and seed produce byte-identical JSONL output.

```sh
cargo run --manifest-path projects/kv-cache-trace-synth/Cargo.toml -- generate \
  --model examples/model.json --workload examples/workload.json \
  --seed 42 --capacity-bytes 1073741824 --output /tmp/trace.jsonl
cargo run --manifest-path projects/kv-cache-trace-synth/Cargo.toml -- sweep \
  --model examples/model.json --workload examples/workload.json \
  --seed 42 --capacities-bytes 1073741824,2147483648,4294967296 \
  --output-dir /tmp/trace-sweep
cargo test --manifest-path projects/kv-cache-trace-synth/Cargo.toml
cargo clippy --manifest-path projects/kv-cache-trace-synth/Cargo.toml --all-targets -- -D warnings
```

A trace is JSON Lines containing timestamp-ordered event records followed by a summary record. Event records identify the request and report token and byte changes; event kinds include admission, allocation, growth, release, admission failure, and eviction. The summary reports admitted, failed, and evicted requests plus peak allocated bytes. Workloads are capped at one million configured requests.

The sweep command runs the same seeded workload against each requested capacity and emits a summary for each capacity, making capacity comparisons reproducible. See the CLI `--help` output for accepted distribution names and all bounds.
