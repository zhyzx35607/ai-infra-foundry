# Bloom-filter sizing and workload planner

This dependency-free crate sizes Bloom filters from an expected distinct-item count and a target false-positive rate, compares bit/hash candidates under a memory ceiling, and runs a deterministic absent-query workload for every candidate. The CLI prints a stable JSON report with the analytic prediction, observed false positives, a selected candidate, and memory-efficiency projections.

The minimum bit budget is `ceil(-n ln(p) / (ln 2)^2)` and the optimal hash count is `round((m/n) ln 2)`, clamped to 1–64. False-positive estimates use `ln_1p` and `exp_m1` to avoid cancellation for large filters. The model assumes independent, uniformly distributed hash locations. The implementation uses seeded, domain-separated double hashing (or enhanced double hashing); these repeatable non-cryptographic hashes approximate that model and are not intended for attacker-controlled keys.

Every report includes a two-sided Hoeffding absolute-error bound at 99% confidence, `sqrt(ln(2 / delta) / (2q))`, where `delta = 0.01` and `q` is the number of absent queries. It describes sampling error under the model assumptions. The report flags each observed rate that falls within the bound; this bound can be wider than the target rate for small query counts.

The planner limits a simulated workload to 1,000,000 inserted items, 1,000,000 absent queries, 64 MiB per filter, 64 hashes, 128 candidates, and 100,000,000 total hash probes. These caps keep CLI runs finite and allocations predictable. The analytic sizing and probability functions are separate from those simulation limits.

Run the deterministic default sweep or provide workload parameters:

```sh
cargo run --manifest-path projects/bloom-filter-planner/Cargo.toml --offline -- sweep \
  --items 10000 --target-fpr 0.01 --max-memory-bytes 65536 \
  --queries 50000 --seed 42 --hash-mode enhanced-double-hash
```

Explicit `--bit-budgets 80000,100000` and `--hash-counts 4,6,8` values can be supplied to compare a custom grid. Invalid, out-of-budget, or excessive simulation settings exit with an error and no JSON report.

Verification:

```sh
cargo test --manifest-path projects/bloom-filter-planner/Cargo.toml --offline
cargo clippy --manifest-path projects/bloom-filter-planner/Cargo.toml --offline --all-targets -- -D warnings
```
