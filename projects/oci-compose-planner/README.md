# OCI Compose Dependency and Startup Planner

This crate statically plans a bounded OCI Compose-like YAML subset. It does not contact a container runtime or execute the plan.

```sh
cargo run --offline --manifest-path projects/oci-compose-planner/Cargo.toml -- manifest.yaml --var DB_TAG=stable
```

Pass `-` to read YAML from standard input. Variables use the explicit `--var NAME=VALUE` syntax. Supported interpolation forms are `${NAME}` and `${NAME:-default}`. Empty supplied values select the default. Unsupported interpolation operators, missing values, and malformed expressions are errors.

Supported manifest fields are top-level `services` and optional `version`. A service may declare `depends_on` as a short sequence or mapping with `condition` values `service_started`, `service_healthy`, and `service_completed_successfully`. Service `healthcheck` supports `test` as a scalar or sequence, `interval`, `timeout`, `retries`, and `start_period`. Common runtime fields such as image, build, command, entrypoint, environment, ports, volumes, networks, restart policy, and labels are accepted but do not affect startup ordering. Other fields are surfaced as warnings.

The YAML reader intentionally supports indentation-based mappings and sequences for this surface, plain or quoted scalar values, and inline list values. Anchors, aliases, flow mappings, block scalars, multi-document streams, and general YAML typing are outside the supported subset. Use one service per mapping entry and quote values containing `#`.

The JSON output includes validation findings, deterministic parallel startup batches, readiness gates, and reverse batch stop order. Undefined dependencies, dependency cycles, absent health checks required by a health gate, invalid health-check values, and unresolved interpolation produce an invalid plan and a nonzero exit code. Unknown Compose fields produce warnings while allowing a plan to be inspected.
