# Protocol Conformance Runner

A standalone runner for deterministic, stateful API scenarios. Scenario files use versioned JSON. Each step declares a request, explicit match operators (`equals`, `exists`, `contains`, `regex`), JSON Pointer extractions, an optional bounded transition, and a deadline in milliseconds. A scenario's `max_steps` bounds transition execution, including cycles.

Captured exchanges are a JSON array of request/response pairs with optional `delay_ms`. The offline adapter consumes exchanges in order and verifies method, path, and body. Reports serialize ordered maps and stable outcome classifications so identical captures produce byte-identical JSON reports.

```sh
cargo test --manifest-path projects/protocol-conformance-runner/Cargo.toml
cargo clippy --manifest-path projects/protocol-conformance-runner/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path projects/protocol-conformance-runner/Cargo.toml -- validate projects/protocol-conformance-runner/fixtures/session.json
cargo run --manifest-path projects/protocol-conformance-runner/Cargo.toml -- run projects/protocol-conformance-runner/fixtures/session.json projects/protocol-conformance-runner/fixtures/session-exchanges.json /tmp/report.json
cargo run --manifest-path projects/protocol-conformance-runner/Cargo.toml -- compare /tmp/report.json /tmp/report.json
```

CLI exits are 0 for successful validation/conformance/compatibility, 1 for assertion or baseline incompatibility, and 2 for invalid input or execution setup errors. The library `Adapter` trait supports local executable implementations. The runner enforces response size and post-exchange deadlines.
