# Bounded Multiplexed LLM Token Stream Core

Transport-independent single-owner scheduler for concurrently generated model streams. Each opened request has its own bounded FIFO, accepts only contiguous sequence numbers starting at zero, and transitions to at most one terminal state (`complete`, `cancel`, or `fail`). Terminal events are delivered after already-queued events. A cancellation or producer failure only changes the named request.

`pop_fair` scans request queues in rotating order and emits one event, preserving FIFO order within each request. The caller controls when to drain, so a slow downstream consumer cannot grow memory beyond `capacity` events per request.

Backpressure policies are `Reject`, which leaves the stream unchanged and returns `Full`, and `FailRequest`, which replaces the newest queued item with a terminal failure, preserving earlier queued events and isolating other requests. Explicit cancellation and producer failure are guaranteed delivery by evicting the newest pending event when the queue is full.

## JSONL harness

Each input line is an operation: `open`, `event`, `cancel`, `fail`, or `drain`. Output is one deterministic JSON object per input line with the configured seed and operation result. Seeds label a replay run. Input order is intentionally the source of deterministic event interleaving.

```sh
cargo run --manifest-path projects/llm-stream-multiplexer/Cargo.toml -- run --seed 7 --capacity 2 --backpressure reject < projects/llm-stream-multiplexer/scenarios/interleaving.jsonl
cargo run --manifest-path projects/llm-stream-multiplexer/Cargo.toml -- run --seed 42 --capacity 2 --backpressure fail-request < projects/llm-stream-multiplexer/scenarios/backpressure.jsonl
cargo run --manifest-path projects/llm-stream-multiplexer/Cargo.toml -- run --seed 11 --capacity 2 < projects/llm-stream-multiplexer/scenarios/cancellation-failure.jsonl
cargo test --manifest-path projects/llm-stream-multiplexer/Cargo.toml
cargo clippy --manifest-path projects/llm-stream-multiplexer/Cargo.toml --all-targets -- -D warnings
```
