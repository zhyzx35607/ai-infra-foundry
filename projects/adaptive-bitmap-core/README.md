# Adaptive Bitmap Core

A dependency-free Rust crate for compressed sets of unsigned 32-bit integers. Values are partitioned by their high 16 bits, with each low 16-bit container stored adaptively as a sorted array, a 65,536-bit bitmap, or coalesced runs.

The set API provides insertion, deletion, membership, inclusive rank, zero-based select, union, intersection, difference, and intersection cardinality. Container conversion compares payload costs and uses deterministic canonical forms so operations and serialization produce stable representations.

The binary encoding is bounded, versioned, and specific to this crate. It is **not** Roaring wire compatible. Decoding checks lengths, ordering, container structure, canonical representation, and trailing data.

Run the deterministic `BTreeSet` oracle verifier and workload benchmarks with:

```text
cargo run --release -- verify --seed 43 --operations 100000
cargo run --release -- bench
```

The benchmark command reports serialized size and measured operation throughput for sparse, dense, clustered, and adversarial distributions.
