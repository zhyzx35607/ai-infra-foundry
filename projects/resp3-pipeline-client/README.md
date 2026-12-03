# RESP3 pipeline client

This crate contains a bounded RESP3 codec and an asynchronous Tokio TCP client. The codec supports fixed-length scalar and bulk values, arrays, maps, sets, attributes, and pushes. Streamed RESP forms return an explicit decoding error. `DecodeLimits` bounds frame bytes, bulk bytes, element count, line length, and nesting depth.

The client encodes commands as arrays of bulk strings. One connection task owns socket reads and writes, with FIFO reply slots, bounded request admission, and a separate bounded push channel. Cancellation or timeout after enqueue leaves the reply slot in place until the wire response arrives. Connection failure is terminal and is fanned out to pending and queued calls. The client never retries commands after a write attempt. Pushes are delivered separately, and pushes are counted as dropped if the bounded receiver is full or closed.

Server errors remain RESP values so callers can inspect their payloads. The `pipeline_stress` example runs a loopback scripted server that fragments frames, interleaves pushes, delays replies to canceled requests, emits server errors, checks reply identity, rejects an oversized response, and observes connection teardown.

Run the focused tests and lint checks from this directory.

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release --example pipeline_stress -- --requests 10000 --cancel-every 7 --fragment-max 3 --seed 155
```

The example accepts `--timeout-ms` to set its overall run deadline. Its default deadline is 120 seconds.
