# Seccomp notification simulator

This crate replays bounded Linux seccomp user-notification scenarios. It never installs a filter, creates a listener, or executes or intercepts a process. Ordered policy rules match a syscall and the conjunction of their unsigned argument predicates; the first matching rule supplies an explicit `allow`, `deny`, or `errno` action. Each outcome records its matched rule (or that the policy default applied), explanation, lifecycle, response, estimated latency, and any failure.

Run a fixture with `cargo run --offline --manifest-path projects/seccomp-notify-simulator/Cargo.toml -- projects/seccomp-notify-simulator/fixtures/fail-closed.json`; use `-` as the scenario path to read JSON from stdin. The input limit is 1 MiB, with at most 10,000 requests and 1,000 rules. The CLI exits 0 when replay has no failures, 2 if any request failed, and 1 for malformed JSON or invalid scenario semantics.

Scenario shape:

```json
{
  "listener": {
    "open": true,
    "timeout_us": 500,
    "delivery_latency_us": 10,
    "evaluation_latency_us": 2,
    "response_latency_us": 8,
    "fail_closed": true
  },
  "policy": {
    "rules": [{
      "syscall": "openat",
      "predicates": [{ "arg": 2, "op": "masked_eq", "value": 0, "mask": 3 }],
      "action": { "kind": "allow" },
      "explanation": "read-only flags"
    }],
    "default": { "kind": "errno", "errno": 13 }
  },
  "requests": [{
    "id": 1,
    "pid": 42,
    "architecture": "x86_64",
    "syscall_number": 257,
    "instruction_pointer": 4198400,
    "syscall": "openat",
    "args": [257, 0, 0, 0, 0, 0]
  }],
  "responses": {}
}
```

Each request has six 64-bit arguments. Predicate operators are `eq`, `ne`, `lt`, `le`, `gt`, `ge`, and `masked_eq`; the latter compares `(argument & mask) == value`. An argument index must be in the range 0–5, and only `masked_eq` accepts a mask. Policy errno values are positive Linux errno numbers from 1 through 4095.

The lifecycle is deterministic. A closed listener fails immediately. For an open listener, estimated completion time is delivery latency plus evaluation latency for each rule examined plus response latency. The request times out when that estimate is greater than or equal to `timeout_us`; timeout latency is reported as the configured budget. If `fail_closed` is true, listener or invalid-response failures return `EPERM`; otherwise the policy default is applied and the failure remains visible in the report. A supplied broker response is checked against the selected policy action: `continue` and `value` are valid for `allow`, while `error` must carry the exact errno selected by `deny` or `errno`. Error responses use positive errno values from 1 through 4095.

Latency values are estimates for comparing broker configurations, not measured wall-clock timing or a model of kernel scheduling. Run the offline checks with:

```sh
cargo test --offline --manifest-path projects/seccomp-notify-simulator/Cargo.toml
cargo clippy --offline --manifest-path projects/seccomp-notify-simulator/Cargo.toml --all-targets -- -D warnings
```
