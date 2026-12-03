# WebAssembly Linear-Memory Growth Analyzer

This analyzer reads the core WebAssembly binary framing and memory limits without instantiating or executing module code. It accounts for imported memories before memories defined in the module, then simulates bounded allocation, release, and explicit `memory.grow` events. Memory capacity is measured in 64 KiB pages; `peak_live_pages` rounds peak live allocation bytes up to whole pages, `peak_pages` reports the highest committed linear-memory size, and `peak_page_utilization` records the highest observed live-byte fraction of committed capacity with its event index.

The parser accepts custom section ID 0 and core section IDs 1 through 12, checks standard section ordering and canonical unsigned LEB128 values, and decodes memory limits in import and memory sections. Unsupported section IDs, import kinds, flags, malformed names, invalid bounds, and shared memories without a maximum are rejected. Resource caps are 16 MiB per module or manifest, 100,000 sections, imports, or memories, 10,000 instances, and 1,000,000 trace events. No bytecode is executed.

## Event manifest

```json
{
  "instances": [
    {
      "name": "worker-1",
      "memory_index": 0,
      "events": [
        {"op": "allocate", "bytes": 131072},
        {"op": "grow", "pages": 2},
        {"op": "release", "bytes": 65536}
      ]
    }
  ]
}
```

Allocation and release events update live bytes; a release larger than the live total is reported and resets the modeled allocation to zero. Allocation demand larger than current committed capacity is reported at that event. Growth events add whole pages unless the requested size would exceed the declared maximum, the WebAssembly address-size limit, or the configured CLI maximum. A failed growth leaves the current and peak committed page count unchanged. Releases do not shrink linear memory.

Run the analyzer with:

```sh
cargo run --offline --manifest-path projects/wasm-memory-growth-analyzer/Cargo.toml -- MODULE.wasm events.json [MAX_PAGES] [HEADROOM_RATIO] [HOTSPOT_PAGES]
```

The CLI emits deterministic JSON with memory bounds, per-instance summaries, and findings that include the zero-based trace event when applicable. It returns status 1 for failed growth, configured maximum violations, or allocations beyond committed capacity; status 2 means invalid input or command-line arguments. The optional headroom ratio must be between zero and one, and the hotspot threshold must be positive.

`fixtures/` contains bounded, unbounded, and growth-failure module binaries with one shared growth trace. The bounded and unbounded modules start at 2 pages and grow by 1 then 2 pages, reaching a peak of 5. The failure fixture has a maximum of 3 pages, so the first event reaches 3 pages and the second event (zero-based index 1) fails; peak and final size remain 3 pages.
