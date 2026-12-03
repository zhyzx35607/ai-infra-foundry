# Semi-Naive Datalog Kernel

A small Rust Datalog engine for positive, range-restricted rules over finite scalar facts. It parses a bounded source language, validates predicate arities and rule safety, schedules predicates by strongly connected components, and computes duplicate-free fixed points with indexed joins and semi-naive deltas.

## Language

Facts and rules end in a period. Variables begin with an uppercase letter or underscore, predicates begin with a lowercase letter, and constants are lowercase identifiers, numbers, or double-quoted strings. Percent signs begin line comments. Anonymous `_` variables and negation are rejected.

```text
edge("north", "east").
edge("east", "south").
path(X, Y) :- edge(X, Y).
path(X, Z) :- path(X, Y), edge(Y, Z).
```

Queries use a `?-` prefix.

```text
?- path("north", Y).
```

The parser limits each source to 1 MiB, at most 100,000 tokens, identifiers to 128 bytes, and string literals to 4 KiB.

## JSON CLI

`run` reads one JSON request from standard input and emits one JSON result. `complete` is false when either evaluator budget is exhausted, and `reason` describes the exhausted budget.

```sh
printf '%s\n' '{"program":"edge(a,b). path(X,Y) :- edge(X,Y).","query":"?- path(a,Y).","max_facts":1000,"max_iterations":100}' \
  | cargo run --release -- run
```

`verify` builds deterministic reachability graphs from a seeded generator and also checks mutual-recursion and multiway-join workloads against a simple naive fixed-point evaluator.

```sh
cargo run --release -- verify --seed 731 --graphs 100 --require-reference-equality
```

Verification output reports relation equality and naive versus semi-naive rule work, along with iteration and derived-fact counters.

## Checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
