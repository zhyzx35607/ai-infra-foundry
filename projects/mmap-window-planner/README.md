# Memory-mapped window planner

This crate computes page-aligned mappings for file ranges and searches page-multiple window sizes under an address-space budget. It reports sequential remaps, sampled range remaps, crossings between windows, aligned mapping peaks, and I/O alignment overhead. Sampled accesses are supplied as explicit deterministic ranges; the planner does not generate random data or perform file I/O.

Run with a JSON workload on stdin:

```sh
cargo run --offline --manifest-path projects/mmap-window-planner/Cargo.toml <<'JSON'
{"file_size":1000000000,"page_size":4096,"address_space_budget":67108864,"io_alignment":4096,"min_window":4194304,"max_window":67108864,"sequential_bytes":1000000000,"sampled_accesses":[{"offset":12345,"length":64}]}
JSON
```

The recommendation minimizes remaps, then sampled boundary crossings, then window size. Each infeasible candidate includes a diagnostic; invalid input and checked arithmetic failures are returned as errors. `layout(offset, length, file_size, page_size)` computes the aligned base, mapping length, and data offset for an individual range.
