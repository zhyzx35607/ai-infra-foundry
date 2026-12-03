# Prefix Cache Isolation Auditor

This standalone Rust CLI checks a shared LLM prefix-cache namespace against explicit isolation boundaries. It compares the cache identities produced for each pair of concrete requests that crosses a configured boundary. An equal identity is an unsafe reuse path, with both requests and the policy locations included as evidence.

## Input format

`schema-v1.json` is the JSON Schema for input version `1.0`. An input contains:

- `dimensions`: the identity attributes available on a request, such as tenant, authorization scope, model, adapter, or prompt version.
- `boundaries`: dimensions whose values must not share a cache entry. Each boundary gives its severity and at least two distinct example values.
- `namespaces`: each cache namespace's identity dimensions. An identity entry may be unconditional or gated by `when`, an equality test against another request dimension. Normalization can trim whitespace and lowercase strings before identity comparison; omitted normalization flags default to `false`.
- `requests`: request templates with one value for every declared dimension, keyed by dimension id. A `null` value represents a missing request attribute. The auditor checks concrete request pairs and synthesizes pairs from each template by replacing only the boundary dimension while holding all other values fixed. This models a possible reuse path while preserving the template's model, authorization, adapter, and other request context.

Identifiers must be unique within their respective collections. Each boundary and condition must refer to a declared dimension. Boundary values must be distinct and non-null. Normalization applies only to strings; a null request value remains unavailable. Numeric inputs use exact decimal equality, so equivalent JSON values such as `1` and `1.0` match. Exponent magnitudes are limited to 1,000,000,000.

## Findings

The auditor reports an unsafe finding when a concrete or synthesized pair differs across a boundary but resolves to the same namespace identity. It classifies the demonstrated cause as a missing identity dimension, a conditional partition bypass, or a normalization collision. Findings include the namespace and boundary, identity policy evidence path, request evidence paths, and a deterministic counterexample containing both requests and their resolved identities.

The analyzer orders namespaces, boundaries, request pairs, and findings by stable identifiers and rule names. It retains a deterministic witness for each distinct rule per namespace and boundary, so one condition does not hide a separate normalization collision. Identical input therefore produces byte-for-byte stable structured output. To bound work, each boundary accepts at most 64 values and policies are rejected when their estimated identity-analysis cost exceeds five million dimension operations. `--fail-on` sets the minimum finding severity that causes a non-zero exit status; it does not suppress lower-severity findings from the report. Accepted levels are `info`, `low`, `medium`, `high`, and `critical`.

## Run

From this directory, run the offline test suite and strict Clippy with:

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```

Audit a fixture with the standalone CLI:

```sh
cargo run --offline -- --input fixtures/missing-tenant-dimension.json
cargo run --offline -- --input fixtures/missing-tenant-dimension.json --fail-on high
```

The CLI emits a structured JSON report to standard output and diagnostics to standard error. A failure threshold only changes the process exit status, so CI can retain all findings while enforcing a chosen severity.
