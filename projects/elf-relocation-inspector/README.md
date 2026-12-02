# ELF Relocation Inspector

A standalone, non-executing ELF32/ELF64 inspector for little- and big-endian files. It reports headers, sections, symbols, and relocation records with deterministic diagnostic codes, severities, section references, and file/relocation offsets.

```sh
cargo run --offline -- file.o
cargo run --offline -- file.o --format text
cargo run --offline -- file.o --pretty --max-file-size 67108864 --max-records 2000000
```

The default file limit is 64 MiB, each aggregate symbol or relocation record set is capped at 2,000,000, and section count is capped at 65,536. Structural failures return a JSON error or concise text error with a stable code. Semantic problems appear in report diagnostics and cause exit status 1. Command, I/O, and file-limit errors exit 2. Supported relocation names include common i386, x86-64, and AArch64 types. Unknown types are preserved numerically and reported as `unsupported_relocation`.
