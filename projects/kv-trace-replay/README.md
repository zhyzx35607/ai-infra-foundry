# KV Trace Replay

Deterministic discrete-event simulator and capacity planner for decoder KV-cache workloads. One JSONL record describes model geometry, followed by request records. Arrival and generation durations are milliseconds. A request holds its prompt KV at arrival, generates one token at each `generation_step_ms`, and releases at its completion timestamp.

```json
{"type":"model","model":{"layers":32,"kv_heads":8,"head_dim":128,"bytes_per_element":2}}
{"id":"r1","arrival_ms":0,"prompt_tokens":512,"generation_tokens":32,"generation_step_ms":2}
```

`bytes_per_element` defaults to 2. KV bytes per token are `layers * kv_heads * head_dim * bytes_per_element * 2` for keys and values. Blank lines and comment lines beginning with `#` are ignored. Request IDs must be unique and prompt lengths positive.

```sh
cargo run --locked -- replay traces/sample.jsonl --block-size 16 --max-blocks 64
cargo run --locked -- sweep traces/sample.jsonl --block-size 16 --capacities 8,16,32,64
cargo run --locked -- generate /tmp/workload.jsonl --seed 42 --count 100
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

The report contains a deterministic timeline at each arrival, generation step, and completion. `per_request` allocation rounds each request up to whole blocks. `global` allocation admits against total token capacity while reporting per-request rounded allocation, making fragmentation visible. Admission reserves each accepted request's full prompt-plus-generation length, preventing capacity overruns during decoding. Admission failures do not enter active occupancy. The timeline ends after the last completion and reports zero allocated blocks on a drained workload.
