# Structured Protocol Fuzzer

A deterministic stateful protocol fuzzer with versioned JSON grammars, response-conditioned transition constraints, replayable sequences, subprocess and length-prefixed TCP adapters, and failure minimization.

Grammar version 1 has `version`, `initial`, `rules`, and `transitions`. Expressions support `literal`, `sequence`, `choice`, bounded `repeat`, and fields with enumerated values and optional omission. A transition names its request rule, expected response, next state, optional context requirements, and context assignments. Generated sequence JSON records the grammar version, seed, requests, and expected responses.

Run a subprocess campaign with `cargo run -- run --grammar fixtures/protocol.json --harness /path/to/program --out findings`. The adapter writes newline-delimited requests, captures stdout, and bounds execution time and total bytes. The library `tcp` adapter uses four-byte big-endian length prefixes in both directions. Save finding JSON files as the replay corpus and invoke `cargo run -- replay --corpus findings/finding-000000.json --harness /path/to/program`.

`cargo run -- campaign` runs a fixed-seed fixture campaign twice against an intentionally faulty harness and checks byte-identical findings, replay, and reduction to one message.
