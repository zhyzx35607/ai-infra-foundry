# Stateful Protocol Conversation Fuzzer

This crate builds bounded protocol conversations from a JSON state machine, replays JSONL cases with state and transition coverage, and minimizes a failing conversation with deterministic event deletion. Its SplitMix64 generator takes an explicit seed. `valid` mode follows enabled transitions; `mutate` mode replaces one generated event with a message or payload rejected at that point.

## Model format

`fixture.json` is a complete example. A model contains a name, initial state, named states, named message classes, and ordered transitions. States can be marked `terminal`; generation stops there and replay rejects later messages. Message `examples` are JSON payloads the generator may choose from. If examples are omitted, the generator synthesizes a payload from field guards where possible.

Each transition has a source state, message class, destination state, zero or more guards, and zero or more actions. All guards must match. `field_equals`, `field_present`, and `field_greater_than` inspect top-level message data. `context_equals` and `context_present` inspect conversation-local context. `set_context`, `copy_field_to_context`, and `remove_context` update that context after a successful transition; a failed copy rejects the event without committing partial updates.

## JSONL and CLI

Each JSONL line is a conversation object with `schema_version`, `seed`, `mode`, and an `events` array. Events have a `message` and optional JSON `data` object. Replay emits one report per input line, including the first failure, final state, trace, and unique states and transition IDs visited.

```sh
cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- generate \
  --model projects/protocol-state-fuzzer/fixture.json --seed 1234 \
  --count 8 --max-len 24 --mode mutate > cases.jsonl

cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- replay \
  --model projects/protocol-state-fuzzer/fixture.json cases.jsonl

cargo run --manifest-path projects/protocol-state-fuzzer/Cargo.toml -- minimize \
  --model projects/protocol-state-fuzzer/fixture.json cases.jsonl > minimized.jsonl
```

Replay and minimize read standard input when no input path is supplied or when the path is `-`. The reducer retains the original first failure class, producing a deterministic 1-minimal event sequence with respect to contiguous deletion.

The checked-in `fixtures/valid.jsonl` exercises all four transitions. `fixtures/failure.jsonl` demonstrates a rejected message and its one-event minimized replay.
