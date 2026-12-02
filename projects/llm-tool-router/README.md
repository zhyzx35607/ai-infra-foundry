# LLM Tool Router

A deterministic routing core for selecting an endpoint from a versioned registry snapshot. It evaluates endpoint availability, health, capabilities, context/output limits, cost and latency ceilings, and explicit exclusions. Every eligible candidate carries its estimate version and score inputs; no-route responses include typed per-endpoint reasons.

## CLI

`cargo run --manifest-path projects/llm-tool-router/Cargo.toml -- snapshot.json request.json [config.json]`

The CLI reads a JSON registry snapshot and request, then writes one JSON `Routed` or `NoRoute` result. Omit the config file to use equal cost, latency, and health weights. Schemas are version 1; see the public Rust structs in `src/lib.rs` for the complete fields. Estimate costs are integer micro-costs per input/output token. Degraded endpoints remain eligible and receive a health penalty; unhealthy endpoints are rejected. Ranking first compares weighted cost/latency/health, then individual cost, latency, health penalty, and endpoint ID ascending.
