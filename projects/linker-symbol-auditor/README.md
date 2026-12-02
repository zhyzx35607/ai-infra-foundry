# Linker Symbol Auditor

An offline static-link model for bounded JSON inventories of object files and archive members. It predicts unresolved references, duplicate strong definitions, selected weak/strong definitions, and archive extraction provenance. It does not inspect ELF/Mach-O/COFF files or model relocations.

Run `cargo run --offline --manifest-path projects/linker-symbol-auditor/Cargo.toml -- manifest.json`; omit the path to read JSON from stdin. The CLI emits a JSON report and exits 1 when unresolved references or duplicate strong definitions exist, 2 for invalid input, and 0 for a clean link.

Manifest fields are `objects`, ordered `archives`, and optional `entry` (defaults to `main`). Each object/member has `name`, `defines` (symbols with `name`, `binding`: `strong`, `weak`, or `local`, optional `visibility`: `default`, `hidden`, `protected`, or `internal`) and `references` (symbol names). Local definitions satisfy only their own object's references. Visibility is preserved in provenance; this inventory-level model does not claim platform-specific interposition behavior.

Archives are scanned left to right once, with members reconsidered to a fixed point while each archive is open. A later archive cannot cause an earlier archive to be rescanned. Extraction requires an unresolved, non-local symbol. Strong definitions outrank weak definitions; duplicate strong definitions are diagnosed and a stable owner-name ordering selects a deterministic representative. Limits: 4096 object/member records, 65536 combined definition/reference records, and 1024 bytes per name.

Example:

```json
{
  "entry": ["main"],
  "objects": [{"name":"main.o","defines":[{"name":"main","binding":"strong"}],"references":["work"]}],
  "archives": [{"name":"libwork.a","members":[{"name":"work.o","defines":[{"name":"work","binding":"weak"}],"references":[]}]}]
}
```

Run tests with `cargo test --manifest-path projects/linker-symbol-auditor/Cargo.toml --offline` and strict linting with `cargo clippy --manifest-path projects/linker-symbol-auditor/Cargo.toml --all-targets --offline -- -D warnings`.
