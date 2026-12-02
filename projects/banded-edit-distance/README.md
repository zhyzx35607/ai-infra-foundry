# Banded Edit Distance

This crate computes byte-oriented Levenshtein distances within a threshold using two
working rows and early exits. Length-difference bounds avoid DP work when a match is
impossible. `search_batch` applies the same bounded-memory primitive to each candidate.

`best_kernel()` selects SIMD-capable execution at runtime. The SIMD kernel batches
independent equality checks (SSE2 on x86 and NEON on AArch64) while the dependent
band recurrence stays scalar. Small thresholds use the scalar comparison path because
dispatch and SIMD setup cost more than a narrow band saves.

Run the seeded benchmark with:

```sh
cargo run --release --manifest-path projects/banded-edit-distance/Cargo.toml -- 20000
```

It reports pairs per second for thresholds 2 and 20 and asserts optimized results match
the scalar reference, including boundary thresholds. On the initial x86_64 run with
20,000 32-byte pairs, scalar throughput was higher for both thresholds; this SIMD
comparison path prioritizes portable correctness and remains a candidate for wider,
longer inputs rather than claiming a speedup on every workload.
