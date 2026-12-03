# Scalar Equality Saturation

A dependency-free Rust optimizer for the expression language `i64` constants, variables, unary `-`, binary `+`, and binary `*`. Every arithmetic operation has explicit two's-complement wrapping semantics (`wrapping_add`, `wrapping_mul`, and `wrapping_neg`), so the algebraic rewrites are valid over the ring of integers modulo 2⁶⁴ and do not rely on floating-point or debug-overflow behavior.

The e-graph hash-conses operator nodes, stores equivalence classes in union-find, tracks parent uses, and runs `rebuild` after unions to canonicalize child classes and merge newly congruent nodes. Pattern rewrites cover constant folding, additive and multiplicative identities/annihilation, double negation, associativity, commutativity, and both directions of distributivity. Saturation is bounded by e-node, iteration, and elapsed-time limits. Extraction uses positive configurable node costs, fixed-point relaxation, and a cycle check while reconstructing the chosen expression.

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release -- optimize '(x + 0) * (2 + 3)' --mul-cost 2
cargo run --release -- eval 'x * 3 + 1' --var x=9223372036854775807
cargo run --release -- verify --seed 144 --expressions 2000 --assignments 100 --max-enodes 20000
```

`optimize` prints the input and extracted expressions, their costs, saturation counters, and the termination reason. `eval` requires values for all variables. `verify` generates seeded expressions and assignments, checks wrapping-semantics equivalence, validates rebuild invariants, enforces the configured graph bound, and confirms extraction does not cost more than the original expression.

All costs (`--const-cost`, `--var-cost`, `--add-cost`, `--mul-cost`, and `--neg-cost`) must be positive integers. The optimizer does not claim a globally minimum expression after a bounded run; its extractor returns the minimum-cost representative in the equivalence information accumulated before the scheduler stopped.
