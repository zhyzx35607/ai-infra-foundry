# Seccomp notification simulator

This crate replays bounded JSON scenarios for Linux seccomp user-notification broker design. It does not install filters, create listeners, or execute/intercept processes. Policy actions are explicit `allow`, `deny`, or `errno`; ordered rules match a syscall and conjunctions of unsigned argument predicates. Results include the matched rule, an explanation, a deterministic latency estimate, and listener/broker failure outcomes.

Run with `cargo run --manifest-path projects/seccomp-notify-simulator/Cargo.toml -- projects/seccomp-notify-simulator/fixtures/fail-closed.json`; use `-` as the scenario path to read stdin. Input is limited to 1 MiB, 10,000 requests, and 1,000 rules. The CLI exits 0 for normal replay, 2 if any request failed closed, and 1 for malformed input or invalid scenario semantics.

Scenario shape:

```json
{
  "listener": { "open": true, "timeout_us": 500, "fail_closed": true },
  "policy": {
    "rules": [{ "syscall": "openat", "predicates": [{ "arg": 2, "op": "eq", "value": 0 }], "action": { "kind": "allow" }, "explanation": "read-only flags" }],
    "default": { "kind": "errno", "errno": 13 }
  },
  "requests": [{ "id": 1, "pid": 42, "syscall": "openat", "args": [257, 0, 0] }],
  "responses": {}
}
```

Responses may be supplied by request id using `continue`, `value`, or `error` tagged variants. The simulator checks a supplied response against the policy action and reports invalid broker responses. This abstraction is for reasoning about broker control flow and does not model kernel scheduling or claim measured wall-clock latency; successful handling is estimated as `min(timeout_us, 100)` and listener failure uses the configured timeout budget.
