# LLM Tool Router

A deterministic routing core for selecting an endpoint from a versioned registry snapshot. It evaluates endpoint availability, health, capabilities, context/output limits, cost and latency ceilings, and explicit exclusions. Every eligible candidate carries its estimate version and score inputs; no-route responses include typed per-endpoint reasons.

## CLI

`cargo run --manifest-path projects/llm-tool-router/Cargo.toml -- snapshot.json request.json [config.json]`

The CLI reads a JSON registry snapshot and request, then writes one JSON `Routed` or `NoRoute` result. Omit the config file to use equal cost, latency, and health weights. Schemas are version 1; see the public Rust structs in `src/lib.rs` for the complete fields. Estimate costs are integer micro-costs per input/output token. Degraded endpoints remain eligible and receive a health penalty; unhealthy endpoints are rejected. Candidate scores include the estimated cost, latency, health penalty, and all applied weights. The primary rank is `cost × cost_weight + latency × latency_weight + health_penalty × 1_000_000 × health_weight`; the router then breaks ties by cost, latency, health penalty, and endpoint ID ascending. No-route results include every endpoint's rejection reasons, or `empty_registry` when the snapshot contains no endpoints.
