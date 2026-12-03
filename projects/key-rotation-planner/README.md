# Key Rotation Planner

A deterministic planner for staged service-key rotation. The version 1 JSON model describes consumers, existing half-open key validity intervals (`[valid_from_ms, valid_until_ms)`), per-consumer propagation delay and simultaneous-key budget, plus activation and retirement bounds. The planner emits activation/retirement windows and diagnostics before a plan is applied; it does not modify key stores.

Run offline with:

```sh
cargo run --offline --manifest-path projects/key-rotation-planner/Cargo.toml -- --input projects/key-rotation-planner/fixtures/valid.json
```

Use `--output FILE` to save the report, or omit `--input` to read JSON from stdin. Reports contain `valid`, a deterministically ordered `plan`, and diagnostics. Diagnostic codes include `COVERAGE_GAP`, `OVERLAP_BUDGET_EXCEEDED`, `UNSATISFIABLE_TIMING`, `UNKNOWN_KEY`, `UNKNOWN_CONSUMER`, `INVALID_INTERVAL`, `INVALID_CONSTRAINT`, `DUPLICATE_ID`, and `UNSUPPORTED_VERSION`.

The planner chooses the earliest permitted activation, then retires the old key no earlier than its requested lower bound or any shared consumer's propagation deadline, while honoring the old key's validity end. Activation must occur within its window and while the replacement is valid. Fixture cases are `valid.json`, `gap.json`, and `overlap.json`.
