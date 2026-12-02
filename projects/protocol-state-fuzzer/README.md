# Stateful Protocol Conversation Fuzzer

A deterministic protocol state-machine generator and JSONL replay/minimization CLI. Models declare `initial`, `states`, `messages`, and transitions (`from`, `message`, `to`, optional `guard` and `action`). Guards/actions are descriptive metadata; acceptance currently follows transition availability.

```sh
cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- generate projects/protocol-state-fuzzer/fixture.json 1234 24 4 > case.jsonl
cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- replay projects/protocol-state-fuzzer/fixture.json case.jsonl
cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- minimize projects/protocol-state-fuzzer/fixture.json case.jsonl > minimized.jsonl
```

Generation chooses only enabled messages before applying the requested number of deterministic mutations. Replay reports visited states, transition IDs, final state, and first rejected frame. Minimize uses deterministic chunk deletion and preserves rejection.
