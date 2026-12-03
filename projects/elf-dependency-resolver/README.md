# ELF Dynamic Dependency Resolver

`elf-dependency-resolver` reads ELF metadata as data and resolves the transitive `DT_NEEDED` graph without loading or executing inspected objects. It accepts bounded 32-bit and 64-bit little-endian ELF files and reports missing libraries, multiple matches, dependency cycles, and the search location selected for each resolved edge.

The Rust crate has no external dependencies, so it builds in offline environments.

The tool makes search inputs explicit. It does not inherit the host's `LD_LIBRARY_PATH`, consult the host loader cache, or use the host's default library directories. For each requester it considers inherited `DT_RPATH` entries, its own `DT_RPATH` when it has no `DT_RUNPATH`, the supplied environment paths, its own `DT_RUNPATH`, and the supplied system roots. `DT_RUNPATH` applies to direct dependencies only; legacy `DT_RPATH` entries are inherited by descendants. `$ORIGIN` and `${ORIGIN}` expand relative to the requesting ELF object's directory. A `DT_NEEDED` value containing `/` is treated as a direct path.

The resolver scans all configured directories for each dependency so it can report ambiguity. The first match in loader search order is selected and recorded, while additional matches remain visible in `candidates`. Paths are canonicalized and repeated references to the same file are collapsed. Search order, graph records, and diagnostics are deterministic.

## Build and run

```sh
cargo test --manifest-path projects/elf-dependency-resolver/Cargo.toml --offline
cargo clippy --manifest-path projects/elf-dependency-resolver/Cargo.toml --offline --all-targets -- -D warnings

cargo run --manifest-path projects/elf-dependency-resolver/Cargo.toml --offline -- \
  --format json \
  --env-path /deployment/extra-libs \
  --system-root /deployment/lib \
  /deployment/bin/service
```

Repeat `--env-path` and `--system-root` to configure multiple directories. The default text report and `--format json` are stable for the same inputs. Exit status is `0` for a complete graph, `1` when dependencies are missing or ambiguous or a cycle exists, and `2` for invalid input or an I/O error. Reports are still written when findings produce status `1`.

## Synthetic CLI check

The CLI verifier generates small synthetic ELF64 files with only the program headers and dynamic metadata needed by this analyzer. They are not executable programs.

```sh
cargo build --manifest-path projects/elf-dependency-resolver/Cargo.toml --offline
python3 projects/elf-dependency-resolver/fixtures/verify_cli.py \
  "${CARGO_TARGET_DIR:-target}/debug/elf-dependency-resolver"
```

The check runs the CLI twice against the same tree and compares the complete JSON byte-for-byte, then verifies the resolved, system-root, missing, ambiguous, and cyclic cases.
