# RISC-V Trace Analyzer

A bounded JSONL analyzer for fixed-width RV32I and RV64I instruction traces. Each nonblank line is an object with a `pc` and a 32-bit `word`; words may be unsigned decimal/JSON integers or quoted hexadecimal strings such as `"0x00500093"`. Records stay in source order even when the PC jumps, and invalid records are diagnosed without terminating the scan.

```sh
cargo run --offline -- fixtures/reference.jsonl
cat fixtures/reference.jsonl | cargo run --offline -- --xlen 32
cargo run --offline -- --pipeline-depth 5 --branch-penalty 2 --load-use-stalls 1 fixtures/reference.jsonl
```

The decoder covers base integer register/immediate ALU operations, loads/stores, branches, jumps, LUI/AUIPC, and RV64 word operations. Encodings from system, fence, atomic, floating-point, and multiply/divide extensions are explicitly unsupported. Unsupported/reserved instructions contribute to `unsupported_instructions`, are retained with a typed string classification, and do not count as retired instructions. Reserved function combinations in otherwise supported opcode groups are rejected.

Reports include mnemonic counts, direct branch target addresses, source-order PC discontinuities, and blocks cut after observed control transfers. Block successor addresses describe possible direct targets and fall-through; they do not claim that a trace observed a branch taken. The pipeline estimate assumes an in-order pipeline with configurable depth, a configurable penalty per control transfer, and a configurable load-use penalty for immediately adjacent register dependencies. It estimates cycles as retired instructions plus those penalties plus pipeline fill; it is not a cycle-accurate execution model. Register zero is excluded from dependencies.

The line reader drains oversized records while retaining at most the configured line size (default 64 KiB). Instruction count and retained diagnostics are bounded (defaults one million and 1,000). `--max-line-bytes`, `--max-instructions`, `--max-diagnostics`, `--xlen`, `--pipeline-depth`, `--branch-penalty`, and `--load-use-stalls` configure those bounds and assumptions. Output is one deterministic JSON report.

Verify offline with `cargo test --offline` and strict linting with `cargo clippy --all-targets --offline -- -D warnings`.
