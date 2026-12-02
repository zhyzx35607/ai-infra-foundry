# DNS Cache Engine

Bounded DNS wire decoder and deterministic TTL cache for resolver tooling and protocol experiments. The crate does not perform network I/O.

Run `cargo test --manifest-path projects/dns-cache-engine/Cargo.toml` and `cargo run --manifest-path projects/dns-cache-engine/Cargo.toml -- <hex-message>`. Hex input may contain whitespace or colons. With no argument, the CLI reads hex from standard input and prints one JSON object.

The decoder handles A, AAAA, NS, CNAME, PTR, and TXT records, preserving unknown or malformed RDATA as raw bytes. `Decoder::feed` buffers partial input up to the configured message limit. Cache time is supplied by the caller as integer seconds, and entries expire at `now >= expires_at`.
