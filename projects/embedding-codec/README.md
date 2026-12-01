# embedding-codec

A dependency-free Rust library and CLI for deterministic scalar and product quantization of finite `f32` embeddings. The codec uses little-endian, versioned frames with CRC-32 validation, codebook metadata, exact length checks, and a one-million-dimension allocation bound.

## CLI

Input vector files are UTF-8 text with one whitespace-separated vector per line. Training writes a checksummed model-only frame; encoding writes a single-vector frame.

```text
cargo run --manifest-path projects/embedding-codec/Cargo.toml -- benchmark --seed 123 --vectors 128 --dimension 16 --kind pq --subvectors 4 --centroids 16
cargo run --manifest-path projects/embedding-codec/Cargo.toml -- train pq training.txt model.evc 4 16
cargo run --manifest-path projects/embedding-codec/Cargo.toml -- encode model.evc query.txt query.evc
cargo run --manifest-path projects/embedding-codec/Cargo.toml -- decode query.evc
```

`train` supports `scalar` and `pq`. PQ training uses deterministic initialization from evenly spaced training rows and Lloyd iterations. Product codebooks may contain 2 through 256 centroids; 16-or-fewer centroid models pack indices as nibbles. The benchmark evaluates nearest neighbors exactly over the fixture, then computes recall against quantized vectors and prints encoded payload bytes per vector plus encode/decode throughput. The benchmark fixture is generated from the supplied seed.

Run formatting, linting, and tests with the commands in the project verification requirements.
