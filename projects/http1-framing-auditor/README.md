# HTTP/1 Framing Auditor

`http1-framing-auditor` parses HTTP/1 request streams with configured byte, line, header, body, and finding limits. It understands fixed-length and chunked bodies, including trailers, and emits JSON Lines. The framing policy module compares strict handling with a compatibility policy that honors a valid `Transfer-Encoding` when it appears with `Content-Length` and selects the first value for conflicting lengths.

Run `cargo run --manifest-path projects/http1-framing-auditor/Cargo.toml -- --jsonl [FILE]`; stdin is used when no file is supplied. `--synthetic` emits three safe adversarial examples before processing stdin. Findings include stable codes such as `conflicting_content_length`, `content_length_with_transfer_encoding`, `invalid_chunk_size`, and `body_limit_exceeded`.

The implementation holds at most `--max-input` input bytes and bounds each line, aggregate header bytes, header count, body bytes, and findings. This is a request-stream auditor: it does not implement response semantics, connection methods such as CONNECT, or content decoding.
