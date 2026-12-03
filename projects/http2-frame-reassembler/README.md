# HTTP/2 frame reassembler

This crate incrementally reconstructs HTTP/2 frames from captured bytes and reports stream lifecycle, SETTINGS changes, flow-control deltas, diagnostics, and protocol violations. It does not open sockets or decrypt TLS; provide bytes from an already available cleartext capture.

The CLI reads hex text from stdin by default. Whitespace and `:`, `-`, `,`, and `_` separators are accepted:

```sh
cargo run --manifest-path projects/http2-frame-reassembler/Cargo.toml -- --format hex capture.txt
```

For a binary capture, select the direction represented by that file:

```sh
cargo run --manifest-path projects/http2-frame-reassembler/Cargo.toml -- --format binary --direction server capture.bin
```

Use transcript input to replay fragments from both endpoints in arrival order. Prefix each line with `C>` for client-to-server or `S>` for server-to-client; blank lines and `#` comments are ignored.

```text
C> 505249202a20485454502f322e300d0a0d0a534d0d0a0d0a
C> 000000040000000000
S> 000000040000000000
```

The JSON report keeps directional counters in `[client_to_server, server_to_client]` order. DATA byte counts exclude padding while flow-control deltas include the full DATA payload, including pad-length and padding bytes. Header blocks are bounded and counted, but HPACK decompression is unsupported and is reported explicitly. Captures that omit the client connection preface are treated as frame streams and receive a diagnostic. The CLI's final report also diagnoses an incomplete preface or frame at end of input and includes pending byte counts.

Run the behavioral checks and lint with:

```sh
cargo test --manifest-path projects/http2-frame-reassembler/Cargo.toml
cargo clippy --manifest-path projects/http2-frame-reassembler/Cargo.toml --all-targets -- -D warnings
```
