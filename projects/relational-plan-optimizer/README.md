# Cost-Based Relational Plan Optimizer

This project implements a small typed relational algebra, statistics-backed
cardinality and cost estimation, deterministic plan rewrites, and a nested-loop
reference executor. Plans support scans, filters, projections, inner joins, and
grouped or global aggregates. `validate_plan` checks column references,
operator types, and output schemas before optimization or execution.

`optimize` pushes safe predicates toward scans, prunes columns that do not
affect results, and searches inner-join orders with subset dynamic programming
up to eight inputs. Larger joins use a deterministic greedy search. Estimates
include rows, row-equivalent CPU work, peak hash-build memory, and a memory cost
term. Equality statistics can include per-value frequencies to model skew.

From the repository root, run:

```sh
python3 -m pytest projects/relational-plan-optimizer/tests
python3 projects/relational-plan-optimizer/cli.py explain --fixture skewed --seed 83
python3 projects/relational-plan-optimizer/cli.py benchmark --seed 83
```

The benchmark checks bag-equivalence with the reference executor and reports
the input and selected join orders, estimated costs, and search effort for
balanced and skewed generated relations.
