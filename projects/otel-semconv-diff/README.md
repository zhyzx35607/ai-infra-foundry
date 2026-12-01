# otel-semconv-diff

A bounded, standalone analyzer for versioned OpenTelemetry semantic-convention catalogs. The input is JSON with `schema_version: 1`, a release string, and convention records containing a stable `id`, `name`, `kind` (`attribute`, `metric`, or `event`), and `type`. Optional `aliases` identify prior names for rename matching. Types are normalized across common spelling variants before comparison.

Run `cargo run --manifest-path projects/otel-semconv-diff/Cargo.toml -- OLD.json NEW.json [--format json|text]`. JSON is deterministic. Exit codes are 0 for compatible, 1 for breaking changes, and 2 for invalid input or execution errors. Per-change severities can be set with `--added`, `--removed`, `--renamed`, and `--type-changed` using `info`, `warning`, or `breaking`.

Synthetic evolution fixtures are in `fixtures/`. Run the large-catalog benchmark with `cargo bench --manifest-path projects/otel-semconv-diff/Cargo.toml --bench catalog`.
