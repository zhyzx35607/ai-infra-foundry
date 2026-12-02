# Retry Budget Analyzer

Analyze finite or unbounded retry policies and nested service call graphs. Attempt limits include the initial request. `attempt_ms`, backoff, jitter, and deadlines use milliseconds. `jitter_ms` is an additive [minimum, maximum] range applied to each retry delay. The deterministic worst-case calculation uses the maximum bound.

Run `cargo run --offline -- fixtures/nested.json` or pipe configuration JSON to stdin. Add `--simulate SAMPLES SEED` for reproducible jitter samples on the root service. Output is stable JSON with sorted service keys and deterministic diagnostic order.

An absent or null `max_attempts` indicates unbounded retries and makes amplification and worst-case delay unbounded. Call graph cycles and undefined services are reported as errors.

```json
{
  "root": "api",
  "services": {
    "api": {
      "policy": {"max_attempts": 3, "backoff": {"base_ms": 10, "multiplier": 2, "max_ms": 100, "jitter_ms": [0, 5]}, "deadline_ms": 250},
      "attempt_ms": 20,
      "calls": ["storage"]
    },
    "storage": {
      "policy": {"max_attempts": 2, "backoff": {"base_ms": 5, "multiplier": 2, "max_ms": 50, "jitter_ms": [0, 0]}, "deadline_ms": 100},
      "attempt_ms": 30,
      "calls": []
    }
  }
}
```
