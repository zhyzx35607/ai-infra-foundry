# SQL Cardinality Estimator

A standalone estimator for a bounded logical-plan subset. Plans are typed JSON trees containing scans, filters, inner equi-joins, and groupings. Filter predicates support equality, numeric ranges, `IS NULL`, and conjunctions. Column references use `alias.column`; scan aliases default to the table name. The CLI reads one JSON document from a file or stdin and emits one JSON result with a postorder estimate for each operator.

## Input

```json
{
  "statistics": {
    "tables": {
      "users": {
        "rows": 1000,
        "columns": {
          "id": { "distinct": 1000, "null_fraction": 0 },
          "age": {
            "distinct": 80,
            "null_fraction": 0.05,
            "histogram": [
              { "lower": 0, "upper": 19, "cumulative_fraction": 0.25 },
              { "lower": 20, "upper": 59, "cumulative_fraction": 0.8 },
              { "lower": 60, "upper": 99, "cumulative_fraction": 1 }
            ]
          }
        }
      }
    }
  },
  "plan": {
    "operator": "filter",
    "id": "young_users",
    "input": { "operator": "scan", "id": "users_scan", "table": "users", "alias": "u" },
    "predicate": {
      "predicate": "range",
      "column": "u.age",
      "lower": 0,
      "upper": 19,
      "include_lower": true,
      "include_upper": true
    }
  }
}
```

Join keys are a non-empty list of `{ "left": "u.id", "right": "o.user_id" }` references, resolved against the corresponding input subtree. A grouping uses a `columns` list; an empty list represents a scalar aggregate and estimates one output row, including for empty input.

## Estimation behavior

- Equality uses `nonnull_rows / distinct` under a uniform-frequency assumption. A histogram singleton bucket improves this estimate using its observed bucket mass. A value outside recorded histogram bounds estimates zero; for upper-only legacy histograms, only values above the final upper bound are known to be outside.
- Numeric ranges use cumulative histogram fractions and interpolate uniformly inside buckets when lower bounds are present. Older upper-only buckets use step estimates. Without a histogram, range selectivity falls back to one third of non-null rows.
- Conjunctions multiply predicate selectivities and assume independence across columns. Repeated constraints on a column are intersected so identical predicates do not double-count and disjoint ranges or unequal equalities estimate zero.
- Equi-joins multiply input rows by the non-null fractions and inverse maximum distinct count for every key. Missing positive distinct counts use `1 / sqrt(max(non-null input rows, 1))`; multi-key correlations are not modeled.
- Group estimates multiply per-column distinct counts, adding one group for a column with NULLs, then cap at input rows. Missing distinct counts use the square root of input rows.
- Missing column statistics use selectivity `0.1` for equality and null checks, or `1/3` for ranges, with reduced confidence and a diagnostic.

Every operator reports its estimated rows, a numeric confidence and high/medium/low label, assumptions, and fallback diagnostics. Estimates are finite and bounded by their input rows (or the join's Cartesian product). Histograms are compact numeric CDFs; the utility can build equi-depth bins from samples and merge weighted histograms deterministically with a hard bin limit.

## Run

```sh
cargo test --manifest-path projects/sql-cardinality-estimator/Cargo.toml
cargo clippy --manifest-path projects/sql-cardinality-estimator/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/sql-cardinality-estimator/Cargo.toml -- projects/sql-cardinality-estimator/fixtures/uniform.json
cargo run --manifest-path projects/sql-cardinality-estimator/Cargo.toml -- projects/sql-cardinality-estimator/fixtures/skewed.json
```

The generated uniform fixture estimates 200 rows for a range over a 1,000-value sequence; the skewed fixture estimates the 900 rows in a 90% singleton value bucket.
