# gRPC Metadata Router

A deterministic, cluster-free routing core for testing gRPC service policies. Method paths use `/package.Service/Method` form. Header names are lowercase ASCII; policy methods and headers support `exact` or `prefix` matches. Policies are evaluated in input order, and the first matching policy is used. Eligible backend weights select a backend using FNV-1a 64-bit over the caller-provided request key.

Backends are excluded when unhealthy, at zero capacity, or configured with zero weight. Decisions distinguish `no_policy_match`, `all_backends_unhealthy`, and `no_eligible_backend`, and list excluded backends with reasons.

Run the JSONL simulator with one `SimulationInput` JSON object per line:

```sh
cargo run --manifest-path projects/grpc-metadata-router/Cargo.toml < requests.jsonl
```

Each input has `request` (`method`, `headers`), `request_key`, and ordered `policies`. Each policy has `name`, `methods`, `headers`, and `backends`; match entries are tagged objects such as `{"kind":"exact","value":"/infer.v1/Run"}`. Backends have `id`, `weight`, optional `capacity` (defaults to unlimited), and optional `healthy` (defaults to true).
