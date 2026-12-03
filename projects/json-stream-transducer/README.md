# JSON Stream Transducer

This standalone Rust package compiles a small JSON path language into a shared-prefix trie and extracts selected values while parsing the input incrementally. The engine does not build a DOM for the source document. It retains the current lexical token, structural state, and selected subtrees that are still being captured.

## Projection paths

Paths start at $ and contain exact object keys, numeric array indices, or array wildcards.

    $.account.name
    $.events[0].payload
    $.events[*].id
    $["metadata.with.dots"].value
    $['escaped\u0020key']

Dot notation accepts ASCII identifiers. Bracket notation accepts nonnegative decimal indices, [*], and single- or double-quoted object keys with JSON escapes. Recursive descent (..) and filter expressions ([?...]) return explicit path errors. Other JSONPath operators are unsupported.

Each matching occurrence is emitted. If an object contains a duplicate key selected by a path, every occurrence produces a result in document order. Selecting a parent object or array preserves duplicate members in that captured JSON value.

## Limits and streaming behavior

StreamExtractor::feed accepts arbitrary byte slices, including slices that split UTF-8 code points, escape sequences, and structural tokens. StreamExtractor::finish validates that the final input contains exactly one complete JSON value. Strings and primitive tokens are validated as soon as each token completes.

The Limits struct bounds nesting depth, the largest pending lexical token, each selected subtree, and the aggregate bytes held by active subtree captures. peak_buffered_input counts the largest lexical token held by the parser and excludes the caller-owned input slice. peak_buffered_capture_bytes reports active selected-subtree bytes separately. emitted_bytes sums the original JSON bytes in selected values, once for each emitted path match, and excludes JSON Lines framing.

Any parsing or limit error terminates that extractor instance. Callers should create a new extractor to process another document.

## CLI

Project from standard input and receive one compact JSON Lines record per match.

    printf '%s' '{"items":[{"id":1},{"id":2}]}' |
      cargo run --release -- project --path '$.items[*].id'

Additional --path options add projections. project accepts --max-depth, --max-buffered-input-bytes, --max-output-bytes, --max-buffered-capture-bytes, and --chunk-bytes. It writes extraction metrics as a JSON object to standard error.

workload creates a large document, extracts its IDs, first payload, and seed, and compares the results with a serde_json DOM oracle. It reports bytes consumed, peak lexical-token buffering, peak active capture bytes, emitted value bytes, and oracle equivalence.

    cargo run --release -- workload --seed 731 --records 100000 --payload-bytes 48

verify generates deterministic documents with escaped strings, Unicode, nested arrays, and varying chunk boundaries. It compares results against the DOM oracle and probes the configured token and nesting limits.

    cargo run --release -- verify --seed 731 --cases 200 --max-chunk-bytes 17

Run the package checks with:

    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test
