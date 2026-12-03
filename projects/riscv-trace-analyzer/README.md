# RISC-V Trace Analyzer

This bounded JSONL analyzer decodes fixed-width RV32I and RV64I instruction traces. Each nonblank line is a JSON object with a `pc` and a 32-bit `word`. Words may be unsigned JSON integers or quoted hexadecimal strings such as `"0x00500093"`. Blank lines are ignored. Nonblank malformed records are diagnosed while scanning continues.

```sh
cargo run --offline --manifest-path projects/riscv-trace-analyzer/Cargo.toml -- projects/riscv-trace-analyzer/fixtures/reference.jsonl
cat projects/riscv-trace-analyzer/fixtures/reference.jsonl | cargo run --offline --manifest-path projects/riscv-trace-analyzer/Cargo.toml -- --xlen 32
cargo run --offline --manifest-path projects/riscv-trace-analyzer/Cargo.toml -- --pipeline-depth 5 --branch-penalty 2 --load-use-stalls 1 projects/riscv-trace-analyzer/fixtures/reference.jsonl
```

The decoder covers base integer register and immediate ALU operations, loads and stores, branches, jumps, LUI/AUIPC, and RV64 word operations. System, fence, atomic, floating-point, vector, compressed, and multiply/divide instructions are explicitly unsupported. Reserved encodings receive stable typed classifications. Unsupported and reserved instructions remain in source order, count toward `unsupported_instructions`, and do not count as retired instructions.

The report includes mnemonic counts, direct branch target addresses, PC discontinuities between adjacent well-formed instruction records, and basic blocks split at control transfers and trace gaps. A direct branch is counted as observed taken only when the immediately following nonblank record is a well-formed instruction at its direct target, and the target differs from the fall-through address. A target equal to fall-through has an ambiguous outcome in a PC-only trace. Block successors describe possible direct targets and fall-through. An indirect `jalr` has no statically known successor.

The pipeline estimate assumes an in-order pipeline with configurable depth, a configurable penalty per control transfer, and a configurable load-use penalty for immediately adjacent register dependencies. Register zero is excluded. Cycles are retired instructions plus modeled stalls plus pipeline fill. Empty traces accrue no fill cycles. This estimate is not a cycle-accurate execution model.

The line reader drains oversized records while retaining no more than the configured line size. Defaults limit lines to 64 KiB, instruction records to one million, and retained diagnostics to 1,000. The options `--max-line-bytes`, `--max-instructions`, `--max-diagnostics`, `--xlen`, `--pipeline-depth`, `--branch-penalty`, and `--load-use-stalls` configure these bounds and assumptions. In RV32 mode, PCs must fit in 32 bits. Output is one deterministic JSON report.

Run the project tests and strict lint checks offline with:

```sh
cargo test --locked --offline --manifest-path projects/riscv-trace-analyzer/Cargo.toml
cargo clippy --locked --offline --manifest-path projects/riscv-trace-analyzer/Cargo.toml --all-targets -- -D warnings
```
