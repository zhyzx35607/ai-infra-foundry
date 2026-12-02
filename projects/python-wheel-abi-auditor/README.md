# Python Wheel ABI and Platform-Tag Auditor

Offline inspection of wheel ZIP metadata, compatibility tags, and native extension filenames. The reader enforces archive, central-directory, entry-count, per-member, total-uncompressed, and compression-ratio limits before accepting an archive. It never extracts wheel contents. Unsafe paths, duplicate members, malformed metadata, and filename/WHEEL tag disagreements are reported as deterministic JSON findings.

Run `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings` from this directory.

Audit one wheel with `cargo run --offline -- path/to/package.whl`. Compare against an explicit JSON target matrix with `--target-matrix targets.json`. The file is an array of objects with `python`, `abi`, and `platform` strings. For example:

```json
[
  {"python":"cp312","abi":"cp312","platform":"manylinux_2_17_x86_64"},
  {"python":"cp313","abi":"cp313","platform":"macosx_14_0_arm64"}
]
```

Python tags, ABI tags, and platform tags are expanded and evaluated independently. `none`, `abi3`, `py3`, and `any` receive their wheel-tag compatibility semantics. Native extensions are inventoried using filename suffixes. Interpreter-specific CPython suffixes absent from the wheel's declared Python tags are definite conflicts. Generic or platform-specific suffixes without a reliable interpreter ABI are reported as uncertain.

The command exits 0 when the audit has no error findings, 1 when audit findings include an error, and 2 when the input or target matrix cannot be read.
