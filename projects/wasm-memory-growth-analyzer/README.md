# WebAssembly Linear-Memory Growth Analyzer

This tool parses the core WebAssembly header and memory section without instantiating or executing the module, then simulates declared allocation, release, and `memory.grow` event traces. Memory sizes are measured in 64 KiB pages. Input module size is capped at 16 MiB, section count at 100,000, and memory count at 100,000. Unsupported shared-memory and custom limit encodings fail explicitly.

## Event manifest

```json
{"instances":[{"name":"worker-1","memory_index":0,"events":[{"op":"allocate","bytes":131072},{"op":"grow","pages":2},{"op":"release","bytes":65536}]}]}
```

Run `cargo run --offline -- MODULE.wasm events.json [max_pages] [headroom_ratio] [hotspot_pages]`. The deterministic JSON report includes memory bounds, per-instance initial, peak, and final pages, peak live allocation bytes, and findings with event indices. Exit status is 1 when a growth failure or configured maximum violation is found, 2 for invalid input, and 0 otherwise.

`fixtures/` contains bounded, unbounded, and growth-failure binary modules with a shared event trace. The hand-calculated expected peak for the bounded and unbounded modules is 5 pages. The failure fixture has an initial 2-page memory with a 3-page maximum, so the second growth event (zero-based event index 1) fails after the first growth reaches 3 pages.
