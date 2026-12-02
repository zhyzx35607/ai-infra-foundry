# Stateful Protocol Conversation Fuzzer

A deterministic protocol state-machine generator and JSONL replay/minimization CLI. Models declare `initial`, `states`, message classes, and transitions (`from`, `message`, `to`, optional `guard` and `action`). Guards named `authorized` require a frame field `authorized: "true"`; `field:key=value` requires an exact string field match. Actions remain descriptive metadata. Duplicate `(from, message)` transitions are rejected to keep replay unambiguous.

```sh
cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- generate projects/protocol-state-fuzzer/fixture.json 1234 24 4 > case.jsonl
cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- replay projects/protocol-state-fuzzer/fixture.json case.jsonl
cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- minimize projects/protocol-state-fuzzer/fixture.json case.jsonl > minimized.jsonl
```

Generation follows enabled transitions with a seeded PRNG, records each frame's source state, and stops when no transition is available. The optional mutation count replaces randomly selected messages with seeded message classes to create near-valid conversations. Replay reports visited states, transition IDs, final state, and first rejected frame. Minimize uses deterministic chunk deletion while preserving the rejection predicate.
