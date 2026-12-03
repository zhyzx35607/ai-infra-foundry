# Bounded tail-sampling engine

This crate buffers spans by `(tenant_id, trace_id)` and makes one explainable sampling decision when a trace receives `sampled_end`, reaches its idle timeout, is evicted to make room, or is flushed at end of input. A trace expires when its deadline is at or before the current logical time. Span event timestamps can arrive out of order. `observed_at_ms` supplies the arrival clock used by the timeout engine. When it is absent, `timestamp_ms` is used. The clock advances monotonically, so an older out-of-order event does not move timeout processing backward.

An embedding event loop can arm a timer from `Sampler::next_deadline_ms()` and call `advance_time()` when it fires. The CLI advances this logical clock from input records and flushes remaining traces at EOF.

The JSONL CLI reads spans from stdin and emits decision records as they become available. Retained records include their spans. Dropped records contain the summary and policy explanations. A final metrics record reports the counters and current buffer size. Invalid or oversized lines produce diagnostic records and do not prevent later lines from being processed.

```sh
cargo run --release -- --config fixtures/policy.json < fixtures/spans.jsonl
```

Without `--config`, the engine uses `EngineConfig::default()`. Configuration is one JSON object. Named policies are evaluated in listed order and form an OR at the top level. `any` and `all` combine predicates within a named policy. A matching policy makes a trace eligible for retention. A configured tenant budget is enforced after policy evaluation and can therefore drop an otherwise eligible trace once the tenant's fixed-window limit has been reached.

```json
{
  "policies": [
    {"name": "errors", "policy": {"kind": "error"}},
    {"name": "slow", "policy": {"kind": "latency", "min_ms": 750}},
    {"name": "important-operation", "policy": {
      "kind": "attribute", "key": "operation", "equals": "checkout"
    }},
    {"name": "baseline", "policy": {
      "kind": "probability", "rate": 0.05, "seed": 42
    }}
  ],
  "max_traces": 4096,
  "max_buffer_bytes": 16777216,
  "trace_timeout_ms": 30000,
  "late_span_policy": "drop",
  "max_closed_traces": 4096,
  "tenant_budgets": {
    "team-a": {"limit": 100, "window_ms": 60000}
  }
}
```

The probability predicate uses a stable hash of the trace identity and seed, so replaying the same trace with the same configuration produces the same probability result. Errors, latency predicates, attribute predicates, and probability predicates can be nested with `any` and `all`. Attribute comparisons use JSON value equality.

The default CLI line limit is 1 MiB. Overlong records are consumed and reported as diagnostics, then processing continues at the next line. Decision JSON objects use `type: "trace_retained"` or `type: "trace_dropped"`; each includes trace identity, completeness, the completion cause, matching policy explanations, and the final reason. Incomplete traces still evaluate configured policies against the spans currently buffered. Retained records include `spans`. The last output object uses `type: "metrics"`.

`max_buffer_bytes` limits the engine's estimated active-trace footprint. The estimate includes serialized span size, span and attribute bookkeeping overhead, trace keys, and fixed container overhead. `max_traces` and `max_closed_traces` separately bound active trace count and late-span history.

```json
{"trace_id":"t-1","tenant_id":"team-a","span_id":"s-1","timestamp_ms":1000,"duration_ms":12,"status":"error","attributes":{"operation":"checkout"},"sampled_end":true}
```

`sampled_end` explicitly marks completion. A root span has no `parent_span_id`. Traces without a root can still be decided when explicitly completed, while timeout, eviction, and end-of-input decisions are marked incomplete. `late_span_policy` accepts `drop` or `reopen`. Reopening starts a fresh buffered generation after a prior decision. The closed-trace cache is bounded by `max_closed_traces`.
