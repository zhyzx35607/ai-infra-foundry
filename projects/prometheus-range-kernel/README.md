# Prometheus-Compatible Range Evaluation Kernel

This crate evaluates `rate`, `increase`, `delta`, `irate`, and
`last_over_time` over ordered float samples. It implements a deliberately
small execution core rather than a PromQL parser or storage engine. The
reference semantics are pinned to Prometheus v2.55.0.

## Range and sample rules

Range selectors are left-open and right-closed, `(evaluation-range,
evaluation]`. Timestamps are integer milliseconds and each series rejects
duplicate or out-of-order timestamps. Labels form a sorted identity map.
Evaluation steps advance from the configured start by the fixed step and stop
at the last step not later than the configured end.

`rate` and `increase` require at least two finite float samples. Counter
resets are corrected by adding the prior counter value at each decrease.
Both functions use Prometheus's average-scrape-interval extrapolation threshold
and counter zero-point adjustment. `rate` divides the extrapolated increase by
the full range duration. `delta` uses the same boundary extrapolation without
counter-reset correction. `irate` uses the last two samples, corrects a reset
to the latest value, and does not extrapolate. `last_over_time` returns the
last float sample in the range.

Explicit stale markers are omitted from selected float samples, matching
Prometheus range-vector handling. If a selected window contains stale markers
but no float samples, the kernel returns a stale-series result. A required
sample count that is not met yields insufficient samples. NaN and infinite
float inputs yield a nonfinite-input result. These outcomes are returned per
series and evaluation step, allowing an empty result to be distinguished from
a numeric zero.

## JSON query plan

Run a query plan from a file or standard input:

```sh
cargo run --release -- eval plan.json
cat plan.json | cargo run --release -- eval
```

The plan has `function`, `range_ms`, `evaluation` with `start_ms`, `end_ms`,
and `step_ms`, and `series` containing `labels` and timestamped `samples`.
A sample is `{"timestamp_ms": 1000, "value": 4.0}` or
`{"timestamp_ms": 2000, "stale": true}`. Output is JSON with one result for
each series and evaluation step.

## Golden and randomized verification

The golden fixture records expected values and statuses from the pinned
Prometheus release for reset, scrape-gap, range-boundary, and stale-marker
cases. Verify it and compare the sliding-window evaluator against a direct
window scan over deterministic generated series:

```sh
cargo run --release -- verify --golden fixtures/prometheus-golden.json --seed 1810 --series 1000
```

The golden comparison uses the absolute and relative tolerances declared in
the fixture. The randomized comparison reports any step whose values or
statuses differ between evaluators.
