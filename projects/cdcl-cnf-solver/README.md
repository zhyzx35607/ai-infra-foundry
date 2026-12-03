# CDCL CNF Solver

A compact Rust SAT solver for bounded DIMACS CNF inputs. The solver uses watched-literal propagation, first-UIP conflict analysis, nonchronological backtracking, and deterministic variable activity. SAT results include a model. UNSAT results include a deletion-free RUP trace that can be checked independently.

## Build and verify

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release -- verify --seed 1809 --formulas 3000 --max-vars 12
```

The verifier compares each generated result with exhaustive search, validates every returned model and RUP proof with the slow checker, and checks that exhausted decision and conflict budgets produce `UNKNOWN`.

## Commands

Read DIMACS from standard input or give a file path. Use `-` as the file path to read standard input explicitly.

```sh
cargo run --release -- solve [limits] [formula.cnf|-]
cargo run --release -- check-model [limits] formula.cnf model.txt
cargo run --release -- check-proof [limits] formula.cnf proof.txt
cargo run --release -- verify [--seed N] [--formulas N] [--max-vars N]
```

`solve` accepts `--max-vars`, `--max-clauses`, `--max-literals`, `--max-decisions`, and `--max-conflicts`. Defaults are 100,000 variables, 1,000,000 clauses, 5,000,000 input literals, and 1,000,000 decisions and conflicts. A budget-limited solve prints `s UNKNOWN`.

Models use one DIMACS-style `v` line with signed variable identifiers and a terminating `0`. Proofs use one `a` line per learned clause, also terminated by `0`. An empty learned clause is written as `a 0`.
