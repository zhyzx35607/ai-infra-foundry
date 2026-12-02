# Merkle Range Proof Engine

This crate builds a bounded Merkle commitment over an ordered stream of raw
records and emits inclusion or contiguous range proofs. Input is newline-
delimited bytes. A final newline terminates the last record without adding an
empty record. Empty files have zero leaves, and blank lines between records
represent empty records.

## Tree and commitments

Leaves are `SHA-256("merkle-range-proof/v1/leaf\\0" || u64_be(byte_length) ||
record_bytes)`. Internal nodes are
`SHA-256("merkle-range-proof/v1/node\\0" || left || right)`. At each level,
adjacent nodes are paired from left to right. An unpaired final node is
promoted unchanged. The empty tree has a separately domain-separated digest.
This shape is deterministic for a fixed ordered record sequence.

The streaming `Builder` accepts explicit maximum record count, record size,
and total payload bytes. CLI defaults cap the corpus at ten million records,
each record at 16 MiB, total payload at 16 GiB, and proof files at 1 MiB.
Proof generation stores leaf digests so it can answer later requests without
re-reading the input stream.

## CLI

```text
merkle-range-proof-engine root records.txt
merkle-range-proof-engine inclusion records.txt 12 proof.json
merkle-range-proof-engine range records.txt 12 20 proof.json
merkle-range-proof-engine verify-inclusion root.json proof.json
merkle-range-proof-engine verify-range root.json proof.json
```

Range bounds are half-open, so `range ... 12 20` proves records 12 through 19.
The root command writes a JSON root to stdout. Proof commands write versioned
JSON proof files and structured status JSON to stdout. Verifiers print a
structured `valid` diagnostic and exit nonzero for a cryptographically
incorrect proof. Malformed metadata and resource-limit violations return a
structured `error` diagnostic on stderr.

Run tests and strict linting offline with:

```text
cargo test --manifest-path projects/merkle-range-proof-engine/Cargo.toml --offline
cargo clippy --manifest-path projects/merkle-range-proof-engine/Cargo.toml --all-targets --offline -- -D warnings
```
