# SQL Plan Lab

A dependency-free Go planner for a deliberately small SELECT subset. It parses projections, comma-separated projection names, `FROM`, inner `JOIN ... ON` equijoins, and `WHERE` predicates joined with `AND`. Predicates support `=`, `!=`, `<`, `>`, `<=`, and `>=`. Column names in join keys are qualified. Table aliases, OR, NULL semantics, aggregation, ordering, outer joins, and SQL expressions are outside the supported grammar.

The logical representation contains scan, filter, join, and projection operators. Physical planning applies catalog cardinality and distinct-value estimates, chooses sequential scans or indexed lookups, then uses dynamic programming to find the least-cost connected left-deep join order for up to 20 tables. Explain output reports estimated rows, cumulative cost, and access or enumeration rationale. Estimates are educational heuristics and do not model correlations or runtime calibration.

Run from this directory:

```sh
go test ./...
go vet ./...
go run ./cmd/sql-plan-lab -seed 42 "SELECT id FROM customers WHERE customers.region = 'west'"
go run ./cmd/sql-plan-lab -bench 1000 "SELECT customers.id FROM customers JOIN orders ON customers.id = orders.customer_id JOIN lineitems ON orders.id = lineitems.order_id WHERE customers.region = 'west'"
```

The synthetic catalog has a reproducible seed option reserved for extending generated statistics. Query fixtures are in `fixtures/`.
