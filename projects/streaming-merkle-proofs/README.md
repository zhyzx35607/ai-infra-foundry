# Streaming Merkle Proofs

This crate hashes UTF-8 or arbitrary byte records supplied one per line. A final newline terminates the previous record and does not create an extra empty record; an empty line in a non-empty stream is an empty record. Leaves and internal nodes use distinct versioned SHA-256 domains. Odd nodes are promoted unchanged to the next level.

The `Root` and `Proof` JSON objects carry format version 1. The builder retains a logarithmic frontier. The CLI commands are `root [input]`, `proof INDEX [input]`, and `verify --root ROOT_JSON` (verification proof JSON is read from stdin). Input `-` means stdin. Proof verification caps JSON at 16 KiB and depth at 64 levels.
