# Python Wheel Auditor

Offline auditor for Python wheel ZIP archives. It bounds entry count, compressed
and decompressed bytes, validates the filename, required `.dist-info` metadata,
and SHA-256/size entries in `RECORD`. It reports unsafe archive paths and script
members as findings without extracting or installing the archive.

Run the checks with `cargo test --manifest-path projects/python-wheel-auditor/Cargo.toml`.

Audit a wheel with `cargo run --manifest-path projects/python-wheel-auditor/Cargo.toml -- path/to/package.whl`.
The command prints one JSON report. It exits 0 when no errors are present, 1
when the wheel violates audit policy, and 2 when the archive cannot be read.
Limits can be configured with `--max-entries`, `--max-compressed`,
`--max-uncompressed`, and `--max-member`.
